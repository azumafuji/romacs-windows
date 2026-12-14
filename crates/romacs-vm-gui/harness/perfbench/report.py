"""Result aggregation, load gating, baseline/campaign deltas, and Markdown reporting."""
import json
from pathlib import Path

import common

HEADLINE_COLUMNS = [
    ('wall', 'wall/CPU (s)'), ('instructions', 'instr'), ('sync_wall', 'sync (s)'),
    ('job_chunk_wall', 'job less gaps (s)'),
    ('peak_rss_kib', 'RSS (KiB)'), ('key_p99', 'key p99 or max (s)'), ('block', 'stall (s)'),
]
DELTA_THRESHOLD = 0.02  # +/-2% counts as unchanged in campaign delta summaries


def gate_walls(rows, max_load):
    """Clear the wall times of rows measured above MAX_LOAD."""
    for r in rows:
        if r.get('load', 0) > max_load:
            cpu_time = r.get('timing') in ('task-clock', 'task-clock-net')
            for engine in common.ENGINE_NAMES:
                for metric in ('wall', 'block', 'first', 'key', 'key_p99', 'key_max', 'sync_wall', 'job_chunk_wall'):
                    if metric == 'wall' and cpu_time:
                        continue
                    if r.get(engine) and r[engine].get(metric) is not None:
                        r[engine][f'{metric}_refused'] = r[engine].pop(metric)
                        if r['group'] == 'headline':
                            r[engine][metric] = None
            time_kind = 'elapsed latency' if cpu_time else 'wall'
            r['note'] = f'{time_kind} refused: load {r["load"]:.1f} > {max_load}; {r["note"]}'
    return rows


def with_ratios(rows, previous):
    """ROWS with Romacs/GNU ratios, and each figure's change against the first
    of PREVIOUS (earlier results, newest first) that has it."""
    before = {}
    for results in previous or ():
        for r in results['rows']:
            for metric, value in (r.get('romacs') or {}).items():
                if value is not None:
                    before.setdefault((r['row'], r.get('timing'), metric), value)
    for r in rows:
        metrics = ('instructions', 'wall', 'block')
        if r['group'] == 'headline':
            metrics += ('key_p99', 'peak_rss_kib', 'sync_wall', 'job_chunk_wall')
        for metric in metrics:
            value = (r['romacs'] or {}).get(metric)
            r[f'{metric}_ratio'] = common.ratio(value, (r['gnu'] or {}).get(metric)) if r.get('comparable', True) else None
            r[f'{metric}_change'] = common.change(value, before.get((r['row'], r.get('timing'), metric)))
            if 'gnu_native' in r:
                r[f'native_{metric}_ratio'] = common.ratio(value, (r['gnu_native'] or {}).get(metric))
            if 'neomacs' in r:
                r[f'neomacs_{metric}_ratio'] = common.ratio(value, (r['neomacs'] or {}).get(metric))
    return common.with_medians(rows)


def resolve_results_path(path):
    """Resolve PATH (a results.json file or a run directory holding one)."""
    target = Path(path).expanduser()
    if target.is_dir():
        target = target / 'results.json'
    if not target.is_file():
        raise SystemExit(f'results file not found: {target}')
    return target


def load_baseline(path):
    """Load an explicit baseline results.json from file or run directory PATH."""
    target = resolve_results_path(path)
    return json.loads(target.read_text()), target


def previous_results(out_root, explicit, current, romacs_lisp):
    """The earlier results to compare with, newest first: EXPLICIT alone (file
    or run directory), or every saved run but CURRENT whose Romacs read its
    Lisp the same way."""
    if explicit:
        return [load_baseline(explicit)[0]]
    found = [json.loads(p.read_text()) for p in out_root.glob('*/*/results.json') if p.parent != current]
    return sorted((r for r in found if r['meta'].get('romacs_lisp') == romacs_lisp),
                  key=lambda r: r['meta']['started'], reverse=True)


def grammar_note(meta):
    """The header's C grammar line, for runs that recorded it."""
    if not meta.get('c_grammar'):
        return []
    grammar = meta['c_grammar']
    return [f'C grammar: GNU {grammar["gnu"]}; Romacs {grammar["romacs"]}.  c-ts-mode rows use each editor’s defaults. '
            'GNU enables Emacs source support by default. Romacs makes it opt-in.  '
            f'"{common.CC_REFERENCE}" rows run GNU\'s CC Mode against Romacs\'s c-mode (c-ts-mode: Romacs has no CC Mode), '
            'a reference for what most GNU users run.', '']


def _primary_delta(r):
    """(metric_name, delta) used to classify a row for campaign comparison."""
    order = ('wall', 'instructions') if r.get('group') == 'session' else ('instructions', 'wall')
    for metric in order:
        value = r.get(f'{metric}_change')
        if value is not None:
            return metric, value
    return None, None


def _format_delta_item(r):
    parts = [f'{label} {common.percent(r.get(f"{metric}_change"))}'
             for label, metric in (('instr', 'instructions'), ('wall', 'wall'))
             if r.get(f'{metric}_change') is not None]
    return f'`{r["row"]}` ({", ".join(parts)})'


def campaign_delta_summary(results, threshold=DELTA_THRESHOLD):
    """Short before/after campaign summary comparing Romacs figures against a
    baseline: improved, regressed, and unchanged rows."""
    rows = [r for r in results['rows'] if r['row'] not in common.ELB_SUMMARIES]
    improved, regressed, unchanged = [], [], []
    instr_deltas, wall_deltas = [], []
    for r in rows:
        if r.get('instructions_change') is not None:
            instr_deltas.append(r['instructions_change'])
        if r.get('wall_change') is not None:
            wall_deltas.append(r['wall_change'])
        _, delta = _primary_delta(r)
        if delta is None:
            continue
        if delta <= -threshold:
            improved.append((delta, r))
        elif delta >= threshold:
            regressed.append((delta, r))
        else:
            unchanged.append((delta, r))
    compared = len(improved) + len(regressed) + len(unchanged)
    if not compared:
        return []
    meta = results['meta']
    label = meta.get('baseline_label') or meta.get('previous') or 'baseline'
    lines = ['', f'## Campaign delta summary (vs {label})', '',
             f'Compared {compared} rows (threshold ±{threshold * 100:.1f}%): '
             f'{len(improved)} improved, {len(regressed)} regressed, {len(unchanged)} unchanged.']
    med_instr, med_wall = common.median(instr_deltas), common.median(wall_deltas)
    med_parts = [f'{name} {common.percent(val)}'
                 for name, val in (('instr', med_instr), ('wall', med_wall)) if val is not None]
    if med_parts:
        lines.append(f'Median Romacs Δ: {", ".join(med_parts)}.')
    if improved:
        improved.sort(key=lambda item: item[0])
        lines.append('- Improved: ' + ', '.join(_format_delta_item(r) for _, r in improved))
    if regressed:
        regressed.sort(key=lambda item: -item[0])
        lines.append('- Regressed: ' + ', '.join(_format_delta_item(r) for _, r in regressed))
    if unchanged:
        lines.append(f'- Unchanged ({len(unchanged)}): ' + ', '.join(f'`{r["row"]}`' for _, r in unchanged))
    return lines


def session_table(results):
    """The session rows, apart: read by wall and block, not instructions."""
    rows = [r for r in results['rows'] if r['group'] == 'session']
    if not rows:
        return []
    lines = ['', 'Sessions: wall from key to result, block the longest time the main VM ran no timer.', '',
             '| row | per | GNU wall | Romacs wall | R/G | GNU block | Romacs block | R/G | R/G instr | note |',
             '|---|---|---:|---:|---:|---:|---:|---:|---:|---|']
    for r in rows:
        gnu, romacs = r['gnu'] or {}, r['romacs'] or {}
        lines.append(f'| {r["row"]} | {r["unit"]} | {common.scaled(gnu.get("wall"), "s")} | '
                     f'{common.scaled(romacs.get("wall"), "s")} | {common.times(r["wall_ratio"])} | '
                     f'{common.scaled(gnu.get("block"), "s")} | {common.scaled(romacs.get("block"), "s")} | '
                     f'{common.times(r["block_ratio"])} | {common.times(r["instructions_ratio"])} | '
                     f'{"; ".join(filter(None, [common.readme.session_extras(r), r["note"]]))} |')
    return lines


def mail_table(results):
    """The mail rows: romacs-mail vs notmuch and loopback SMTP send UI block."""
    rows = [r for r in results['rows'] if r['group'] == 'mail']
    if not rows:
        return []
    lines = ['', 'Mail: romacs-mail vs notmuch (index/search/count/show/tag) and loopback SMTP send UI block.', '',
             '| workload | per | Ref instr | Romacs instr | R/Ref | Δ instr | Ref wall | Romacs wall | R/Ref | Δ wall | note |',
             '|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---|']
    for r in rows:
        ref, romacs = r['gnu'] or {}, r['romacs'] or {}
        lines.append(f'| {r["row"]} | {r["unit"]} | {common.scaled(ref.get("instructions"), "instructions")} | '
                     f'{common.scaled(romacs.get("instructions"), "instructions")} | {common.times(r["instructions_ratio"])} | '
                     f'{common.percent(r["instructions_change"])} | {common.scaled(ref.get("wall"), "s")} | '
                     f'{common.scaled(romacs.get("wall"), "s")} | {common.times(r["wall_ratio"])} | '
                     f'{common.percent(r["wall_change"])} | {r["note"]} |')
    return lines


def headline_key_cell(figures):
    count = figures.get('key_count')
    if count is None:
        return '-'
    if count < common.headline.MIN_KEYS_FOR_P99:
        value = figures.get('key_max')
        if value is not None:
            maximum = f'max {value:.4g}'
        elif figures.get('key_max_refused') is not None:
            maximum = f'max {figures["key_max_refused"]:.4g} raw'
        else:
            maximum = '-'
        return f'{maximum} (n={count}, need {common.headline.MIN_KEYS_FOR_P99} for p99)'
    value = figures.get('key_p99')
    return f'{value if value is not None else "-"} (n={count})'


def headline_cell(figures, metric):
    if metric == 'key_p99':
        return headline_key_cell(figures)
    share = figures.get('unresolved', {}).get(metric)
    if share is not None:
        return f'unresolved (idle {share:.1%} of gross)'.replace('.0%', '%')
    value = figures.get(metric)
    if value is not None:
        return str(value)
    if metric in ('sync_wall', 'job_chunk_wall') and (raw := figures.get(f'{metric}_refused')) is not None:
        return f'{raw:.4g} raw'
    return '-'


def headline_cells(figures):
    medians = [headline_cell(figures, key) for key, _ in HEADLINE_COLUMNS]
    fields = [key for key, _ in HEADLINE_COLUMNS] + [
        'key_count', 'key_max', 'counted_seconds', 'process_task_clock', 'process_instructions',
        'setup_instructions', 'armed_idle', 'idle_task_clock', 'idle_instructions']
    raw = [[sample.get(key) for key in fields] for sample in figures['samples']]
    return medians + [json.dumps(raw, separators=(',', ':')) if raw else '-']


def headline_table(results):
    rows = [r for r in results['rows'] if r['group'] == 'headline']
    if not rows:
        return []
    profile = results['meta'].get('romacs_profile') or 'unknown'
    labels = ['workload', 'per', *(f'{engine} {label}' for engine in ('GNU', 'Romacs')
                            for label in [*(label for _, label in HEADLINE_COLUMNS), 'raw']),
              *(f'R/G {label if key != "key_p99" else "key p99"}' for key, label in HEADLINE_COLUMNS), 'note']
    lines = ['', f'Headline (Romacs profile: {profile}). Release claims require a release build.', '',
             'For streaming, CPU task-clock and instructions cover the same editor threads from the first key '
             'through settling. Stream-only rows omit the stall timer and subtract the armed idle rate per metric. '
             'A result is unresolved if idle exceeds 25% of gross or the estimate is nonpositive in any round. '
             'The two-chat typing row shows gross counters. The raw JSON retains the gross counts and every chunk.', '',
             'Sync measures the delta handler and its direct redisplay. Job less gaps reports elapsed job time '
             'per chunk after subtracting the scheduled 20 ms between chunks, so timer delays can still count.', '',
             'The private editor is paused briefly to attach perf with a stable thread list. '
             'It resumes before either counter is enabled.', '',
             'Settling allows 30 seconds per phase and requires four half-second CPU samples in a common idle band '
             '(30% or 0.06 cores, whichever is larger). The armed check observes at least six seconds before the baseline. '
             'The post-stream check uses the armed rate as its ceiling with that margin.', '',
             'Times and instructions are medians. RSS and stall are maxima. Key p99 needs 200 overlapping keys, '
             'otherwise the cell gives the maximum.', '',
             'Raw rounds list wall/CPU seconds, instructions, sync seconds, job seconds less gaps per chunk, '
             'peak RSS KiB, key p99 seconds, stall seconds, '
             'key count, key max seconds, counted seconds, process task-clock seconds, process instructions, '
             'setup instructions, the armed idle control, and idle task-clock and instructions over the counted window. '
             'Process and idle counts are round totals.', '',
             '| ' + ' | '.join(labels) + ' |', '| ' + ' | '.join(['---'] * len(labels)) + ' |']
    for r in rows:
        values = [r.get(f'{key}_ratio') for key, _ in HEADLINE_COLUMNS]
        ratios = [f'{value:.3g}x' if value is not None and value < .1 else common.times(value) for value in values]
        note = ' '.join(r['note'].splitlines()).replace('|', r'\|')
        cells = [r['row'], r['unit'], *headline_cells(r['gnu']), *headline_cells(r['romacs']), *ratios, note]
        lines.append('| ' + ' | '.join(cells) + ' |')
    return lines


def neomacs_table(results):
    """neomacs's column, apart: only a run with --neomacs has one."""
    rows = [r for r in results['rows'] if 'neomacs' in r]
    if not rows:
        return []
    build = results['meta']['neomacs']
    lines = ['', f'neomacs {build["version"]}, commit {build["commit"] or "not given"}: as it installs.', '',
             '| workload | neomacs instr | R/N | neomacs wall | R/N |', '|---|---:|---:|---:|---:|']
    for r in rows:
        lines.append(f'| {r["row"]} | {common.scaled(r["neomacs"].get("instructions"), "instructions")} | '
                     f'{common.times(r.get("neomacs_instructions_ratio"))} | '
                     f'{common.scaled(r["neomacs"].get("wall"), "s")} | '
                     f'{common.times(r.get("neomacs_wall_ratio"))} |')
    return lines


def elb_table(results):
    """The elisp-benchmarks rows, apart: pure Lisp compute, not an editor workload."""
    rows = [r for r in results['rows'] if r['group'] == 'elb']
    if not rows:
        return []
    meta = results['meta']
    native = meta.get('elb_native')
    lines = ['', f'GNU ELPA elisp-benchmarks {common.ELB[0]} (pure Lisp compute): GNU .elc'
             + (', GNU native-compiled' if native else '; the GNU engine has no native compilation')
             + f', Romacs {meta["romacs_lisp"]}.', '',
             '| member | GNU instr | GNU native instr | Romacs instr | R/G | GNU wall | GNU native wall | Romacs wall '
             '| R/G | R/native | note |', '|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|']
    for r in rows:
        gnu, native_, romacs = r['gnu'] or {}, r.get('gnu_native') or {}, r['romacs'] or {}
        lines.append(f'| {r["row"]} | {common.scaled(gnu.get("instructions"), "instructions")} | '
                     f'{common.scaled(native_.get("instructions"), "instructions")} | '
                     f'{common.scaled(romacs.get("instructions"), "instructions")} | '
                     f'{common.times(r["instructions_ratio"])} | '
                     f'{common.scaled(gnu.get("wall"), "s")} | {common.scaled(native_.get("wall"), "s")} | '
                     f'{common.scaled(romacs.get("wall"), "s")} | {common.times(r["wall_ratio"])} | '
                     f'{common.times(r.get("native_wall_ratio"))} | {r["note"]} |')
    return lines


def table(results):
    """The markdown table of RESULTS."""
    meta = results['meta']
    change_src = meta.get('baseline') or meta['previous'] or 'none'
    lines = [f'# perfbench {meta["commit"][:12]} ({meta["started"]})', '',
             f'Romacs `{meta["romacs"]}` (sha256 {meta["romacs_sha256"][:12]}), runtime `{meta["runtime"]}`; '
             f'GNU `{meta["gnu"]}`.  Runs {meta["runs"]}; rows {", ".join(meta.get("only") or ["all"])}; '
             f'{meta.get("seconds", 0) // 60:.0f} min {meta.get("seconds", 0) % 60:.0f} s; '
             f'load {meta["load_start"]:.1f} at start, {meta["load_end"]:.1f} at end, walls refused above '
             f'{meta["max_load"]}.  Change: against {change_src}.  Romacs Lisp: {meta["romacs_lisp"]}.', '',
             *grammar_note(meta)]
    main_rows = [r for r in results['rows'] if r['group'] not in ('elb', 'session', 'headline', 'mail')]
    if main_rows or not results['rows']:
        lines += ['| workload | per | GNU instr | Romacs instr | R/G | Δ instr | GNU wall | Romacs wall | R/G | Δ wall | note |',
                  '|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---|']
        for r in main_rows:
            gnu, romacs = r['gnu'] or {}, r['romacs'] or {}
            lines.append(f'| {r["row"]} | {r["unit"]} | {common.scaled(gnu.get("instructions"), "instructions")} | '
                         f'{common.scaled(romacs.get("instructions"), "instructions")} | '
                         f'{common.times(r["instructions_ratio"])} | '
                         f'{common.percent(r["instructions_change"])} | {common.scaled(gnu.get("wall"), "s")} | '
                         f'{common.scaled(romacs.get("wall"), "s")} | {common.times(r["wall_ratio"])} | '
                         f'{common.percent(r["wall_change"])} | {r["note"]} |')
    lines += session_table(results) + mail_table(results) + headline_table(results) + elb_table(results) + neomacs_table(results)
    if meta.get('baseline'):
        lines += campaign_delta_summary(results)
    for line in results['skipped']:
        lines.append(f'\nNot run: {line}')
    if results['meta'].get('timings'):
        lines.append('\nTime per runner: ' + ', '.join(f'{label} {seconds:.0f} s' for label, seconds in results['meta']['timings']))
    return '\n'.join(lines) + '\n'


__all__ = [
    'DELTA_THRESHOLD', 'HEADLINE_COLUMNS', 'campaign_delta_summary', 'elb_table', 'gate_walls',
    'grammar_note', 'headline_cell', 'headline_cells', 'headline_key_cell', 'headline_table',
    'load_baseline', 'mail_table', 'neomacs_table', 'previous_results', 'resolve_results_path',
    'session_table', 'table', 'with_ratios',
]
