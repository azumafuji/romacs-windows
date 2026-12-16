#!/usr/bin/env python3
"""perfbench's row selection, figures and README tables, without an engine.

Run: python3 -B -m unittest discover -s crates/romacs-vm-gui/harness/perfbench -p 'test_perfbench*.py'
"""
import contextlib
import hashlib
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock
from pathlib import Path

import perfbench as pb
import headline
import readme


def sample(instructions, seconds, errors=()):
    return {'instructions': instructions, 'seconds': seconds, 'errors': list(errors)}


def member_row(name, gnu, native, romacs, load=1.0):
    made = pb.row(f'elb {name}', 'elb', 'run', gnu, romacs, 3)
    made.update(gnu_native=native, load=load)
    return made


def results(rows, native=True):
    meta = {'started': '20261105T180000Z', 'commit': 'a' * 40, 'fixtures': {'commit': 'b' * 40}, 'runs': 3,
            'max_load': 8.0, 'elb_native': native}
    return {'meta': meta, 'skipped': [], 'rows': pb.with_ratios(rows, None)}


class Headline(unittest.TestCase):
    def test_stream_packages_can_use_a_local_mirror_beside_the_gnu_pin(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / 'perfbench-packages' / 'gptel'
            source.mkdir(parents=True)
            pb.git('init', '-q', cwd=source)
            (source / 'gptel.el').write_text('(provide \'gptel)\n')
            pb.git('add', 'gptel.el', cwd=source)
            pb.git('-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.org',
                   'commit', '-qm', 'package', cwd=source)
            pin = pb.git('rev-parse', 'HEAD', cwd=source).strip()
            work = root / 'work'
            work.mkdir()
            env = {'PATH': os.environ['PATH'], 'HOME': str(root / 'home'), 'GIT_ALLOW_PROTOCOL': 'file',
                   'ROMACS_GNU_SOURCE': str(root / 'mirror')}
            with mock.patch.dict(os.environ, env, clear=True):
                checkout = pb.headline_package(work, 'gptel', 'https://invalid.example/gptel', pin)
                with self.assertRaisesRegex(pb.Refused, 'does not match its pinned checkout'):
                    pb.headline_package(work, 'gptel', 'https://invalid.example/gptel', '0' * 40)
            self.assertEqual(pb.git('rev-parse', 'HEAD', cwd=checkout).strip(), pin)
            self.assertEqual((checkout / 'gptel.el').read_text(), "(provide 'gptel)\n")

    def test_failed_package_git_stderr_reaches_the_pin_log(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / 'bad-package'
            source.mkdir()
            ctx = mock.Mock(work=root, fixtures=root, log=mock.Mock())
            stream = next(case.name for case in headline.ROWS if case.operation == 'stream')
            with (mock.patch.dict(os.environ, {'ROMACS_PERFBENCH_GPTEL_SOURCE': str(source),
                                             'ROMACS_GNU_SOURCE': str(root / 'mirror')}),
                  mock.patch.object(headline, 'PACKAGES', {'gptel': headline.PACKAGES['gptel']}),
                  mock.patch.object(headline, 'fixtures', return_value=({}, {}))):
                pb.prepare_headline(ctx, {}, [stream])
            name, log = ctx.log.call_args.args
            self.assertEqual(name, 'headline gptel pin')
            self.assertIn(f"fatal: repository '{source}' does not exist", log)

    def test_save_refusal_names_the_file(self):
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            corpus = work / 'mixed.txt'
            corpus.write_bytes(b'a\n')
            ctx = mock.Mock(work=work, runs=1, headline={'corpus': corpus})
            batch = mock.Mock()
            batch.once.side_effect = pb.Refused('editor exited 1: No such file or directory')
            case = headline.Workload('visit edit save test', 'save', size=2)
            figures = pb.headline_batch(ctx, batch, case)
            attempted = batch.once.call_args.kwargs['extra']['PERFBENCH_FILE']
            self.assertIn(attempted, figures['gnu']['failed'])
            self.assertIn(attempted, figures['romacs']['failed'])

    def test_save_peak_rss_runs_the_editor_without_gnu_time(self):
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            ctx = mock.Mock(fixtures=work, engines={'gnu': '/bin/true'}, memory={}, store=None)
            ctx.scratch.return_value = work / 'test.stat'
            batch = pb.Batch.__new__(pb.Batch)
            batch.ctx, batch.env, batch.world_ceiling = ctx, {'gnu': {}}, None
            ctx.store_since.return_value = {}

            def run(argv, env, cwd, timeout, *_args, **_options):
                self.assertEqual(argv[0], sys.executable)
                output, _, _ = pb_run(argv, env, cwd, timeout, check=True)
                self.assertRegex(output, r'PERFBENCH_RSS [1-9][0-9]*')
                return output + '\nPERFBENCH (:workload headline :skipped t :loaded nil)\n', 0, 1

            pb_run = pb.run
            with mock.patch.object(pb, 'run', side_effect=run):
                batch.once('gnu', 'headline', skip=True, headline_run=True, rss=True)

    def test_area_and_individual_rows_reach_the_runner(self):
        names = [case.name for case in headline.ROWS]
        self.assertEqual(len(names), 16)
        self.assertEqual(len(set(names)), len(names))
        self.assertEqual(pb.selection(['headline'], pb.catalogue()), (names, False))
        self.assertEqual(pb.selection([names[-1]], pb.catalogue()), ([names[-1]], False))
        self.assertEqual(pb.selection(['stream 100-byte chunk into * MB chat'], pb.catalogue()),
                         ([case.name for case in headline.ROWS if case.operation == 'stream'], False))
        self.assertEqual([group for group, _ in pb.plan(None, set(names), False)], [[name] for name in names])

    def test_large_transcript_has_its_own_setup_deadline(self):
        for case in headline.ROWS:
            if case.operation == 'stream':
                session = mock.Mock()
                pb.headline_arm(None, session, case, Path('/tmp/done'))
                timeout = session.ask.call_args.args[1]
                if case.size == 100_000_000:
                    self.assertGreater(timeout, pb.HEADLINE_TIMEOUT)
                else:
                    self.assertEqual(timeout, pb.HEADLINE_TIMEOUT)

    def test_only_typing_loads_the_headline_stall_timer(self):
        ctx = mock.Mock(headline={'packages': []})
        for case in headline.ROWS:
            if case.operation in headline.GUI:
                session = mock.Mock()
                with mock.patch.object(pb, 'Session', return_value=session):
                    pb.headline_gui_setup(ctx, 'gnu', case, mock.Mock())
                self.assertEqual(str(pb.SESSION_LISP) in session.ask.call_args.args[0],
                                 case.operation != 'stream')

    def test_corpus_order_ascii_newlines_and_checksum(self):
        with tempfile.TemporaryDirectory() as directory:
            tree = Path(directory)
            for name, data in [('src/z.h', b'z\n'), ('src/a.c', b'a\n'), ('src/b.c', b'b'),
                               ('lisp/sub/bad.el', b'\xc3\xa9\n'), ('lisp/sub/x.el', b'x\n'),
                               ('lisp/sub.el', b's\n'), ('lisp/y.el', b'y\n'),
                               ('lib-src/a.c', b'c\n'), ('test/z.el', b'last\n')]:
                path = tree / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(data)
            want = b'a\nz\ns\nx\ny\nc\n'
            got = headline.corpus(tree, minimum=11)
            self.assertEqual(got, want)
            self.assertEqual(headline.corpus(tree, minimum=11), got)
            digest = headline.sha256(want).hexdigest()
            self.assertEqual(headline.verify_corpus(got, digest), digest)
            with self.assertRaisesRegex(ValueError, 'pinned SHA-256'):
                headline.verify_corpus(got + b'!', digest)

    def test_row_reports_medians_raw_samples_and_an_independent_refusal(self):
        case = headline.ROWS[-1]
        gnu = [{'wall': .1, 'instructions': 123, 'block': .1, 'key_p99': .01,
                'key_latencies': [.005, .01], 'check': 23}]
        romacs = [{'wall': .2, 'instructions': 100, 'block': .05, 'key_p99': .02,
                   'key_latencies': [.02], 'check': 23}]
        made = pb.headline_row(case, 1, {'gnu': headline.figures(gnu), 'romacs': headline.figures(romacs)})
        made = pb.with_ratios([made], None)[0]
        self.assertEqual(made['wall_ratio'], 2)
        self.assertEqual(made['instructions_ratio'], 100 / 123)
        self.assertEqual(made['gnu']['samples'], gnu)
        self.assertIsNone(made['romacs']['key_p99'])
        self.assertEqual(made['romacs']['key_max'], .02)
        table = '\n'.join(pb.headline_table({'rows': [made], 'meta': {}}))
        for field in ('GNU', 'Romacs', '123', '2.00x', '0.1', 'max', 'n=1', 'raw'):
            self.assertIn(field, table)
        refused = headline.figures([], 'owner cannot start')
        made = pb.headline_row(case, 1, {'gnu': headline.figures(gnu), 'romacs': refused})
        self.assertIsNone(pb.with_ratios([made], None)[0]['wall_ratio'])
        self.assertIsNone(made['romacs']['instructions'])
        self.assertEqual(made['romacs']['samples'], [])
        self.assertIn('owner cannot start', made['note'])

    def test_a_failed_round_keeps_the_other_engines_measurement(self):
        ctx = mock.Mock(runs=2)
        case = headline.ROWS[-1]

        def sample(engine):
            if engine == 'romacs':
                raise pb.Refused('owner cannot start')
            return {'wall': 1, 'instructions': 10, 'check': 20}

        made = pb.headline_rounds(ctx, case, sample)
        self.assertEqual(len(made['gnu']['samples']), 2)
        self.assertEqual(made['gnu']['instructions'], 10)
        self.assertEqual(made['romacs']['failed'], 'owner cannot start')
        self.assertIsNone(made['romacs']['wall'])

    def test_peak_rss_survives_the_wall_load_gate(self):
        case = next(case for case in headline.ROWS if case.size)
        data = headline.figures([{'wall': 1, 'instructions': 10, 'peak_rss_kib': 70, 'check': 20}])
        made = pb.headline_row(case, 1, {'gnu': data, 'romacs': dict(data)}) | {'load': 10}
        pb.gate_walls([made], 8)
        self.assertIsNone(made['gnu']['wall'])
        self.assertEqual(made['gnu']['samples'][0]['wall'], 1)
        self.assertEqual(made['gnu']['peak_rss_kib'], 70)

    def test_stream_totals_become_cost_per_real_chunk(self):
        case = next(case for case in headline.ROWS if case.operation == 'stream')
        _, chunks = headline.stream_steps(case)
        durations = [.01] * chunks
        job = 2 + (chunks - 1) * headline.STREAM_GAP
        report = [[0, job, None, chunks, None], None, durations, [case.size + 50], [1280, 900]]
        counter = pb.headline_counters
        measured = counter.Window(2, .8, 1000)
        idle = counter.Window(1, .1, 100)
        cost = counter.cost(measured, idle, chunks, net=True)
        got = pb.headline_gui_figures(case, report, [], cost)
        self.assertAlmostEqual(got['wall'], .6 / chunks)
        self.assertEqual(got['instructions'], 800 / chunks)
        self.assertEqual((got['idle_task_clock'], got['idle_instructions']), (.2, 200))
        self.assertAlmostEqual(got['sync_wall'], .01)
        self.assertAlmostEqual(got['job_chunk_wall'], 2 / chunks)
        self.assertEqual(got['chunk_wall'], durations)
        report[0][3] -= 1
        with self.assertRaisesRegex(pb.Refused, f'expected {chunks} measured chunks'):
            pb.headline_gui_figures(case, report, [], cost)

    def test_stream_unresolved_metric_has_no_ratio_or_headline_win(self):
        case = next(case for case in headline.ROWS if case.operation == 'stream')
        counter = pb.headline_counters
        zero = counter.Window(2, 0, 0)
        gnu = counter.cost(counter.Window(2, 1, 1600), counter.Window(2, .26, 400), 1, net=True)
        romacs = counter.cost(counter.Window(2, .1, 100), zero, 1, net=True)
        self.assertIsNone(gnu['wall'])
        self.assertEqual(gnu['instructions'], 1200)
        figures = {engine: headline.figures([sample | {'check': 1}])
                   for engine, sample in (('gnu', gnu), ('romacs', romacs))}
        made = results([pb.headline_row(case, 1, figures)])
        made['meta']['romacs_profile'] = 'release'
        row = made['rows'][0]
        self.assertIsNone(row['wall_ratio'])
        self.assertAlmostEqual(row['instructions_ratio'], 100 / 1200)
        self.assertIn('unresolved (idle 26% of gross)', '\n'.join(pb.headline_table(made)))
        self.assertEqual(list(readme.wins(made)), [])
        idle = counter.Window(2, 1, 1750)
        cost = counter.cost(counter.Window(2, 1, 1600), idle, 1, net=True)
        self.assertEqual((cost['wall'], cost['instructions']), (None, None))
        self.assertEqual(cost['process_instructions'], 1600)

    def test_paired_counters_refuse_partial_thread_coverage(self):
        counter = pb.headline_counters
        pairs = {123: (5, 6), 124: (7, 8), 125: (9, 10)}
        reads = {5: (40_000_000, 40, 40), 6: (200, 40, 40),
                 7: (20_000_000, 20, 20), 8: (300, 20, 20),
                 9: (0, 0, 0), 10: (0, 0, 0)}
        with mock.patch.object(counter, 'read_event', side_effect=reads.__getitem__):
            got = counter.read_window(pairs, 123, .5)
            self.assertEqual((got.elapsed, got.task_clock, got.instructions), (.5, .06, 500))
            for incomplete in ((300, 20, 19), (300, 19, 19)):
                reads[8] = incomplete
                with self.assertRaisesRegex(RuntimeError, 'paired counters on thread 124'):
                    counter.read_window(pairs, 123, .5)
            reads[8] = (300, 20, 20)
            reads[5] = reads[6] = (0, 0, 0)
            self.assertEqual(counter.read_window(pairs, 123, .5), counter.Window(.5, .02, 300))
            reads[7] = reads[8] = (0, 0, 0)
            with self.assertRaisesRegex(RuntimeError, 'live editor process'):
                counter.read_window(pairs, 123, .5)
            self.assertEqual(counter.read_window(pairs, 123, .5, allow_idle=True), counter.Window(.5, 0, 0))

    def test_stopped_editor_resumes_on_attach_failure(self):
        counter = pb.headline_counters
        with mock.patch.object(counter.os, 'kill') as send, \
             mock.patch.object(counter.os, 'waitid', return_value=True) as wait:
            with self.assertRaisesRegex(RuntimeError, 'attachment failed'):
                with counter.stopped(123):
                    raise RuntimeError('attachment failed')
            self.assertEqual(send.call_args_list, [mock.call(123, counter.signal.SIGSTOP),
                                                   mock.call(123, counter.signal.SIGCONT)])
            wait.assert_called_once_with(os.P_PID, 123, os.WSTOPPED | os.WNOHANG)

    def test_stream_window_includes_the_settle_after_the_last_chunk(self):
        counter = pb.headline_counters
        case = next(case for case in headline.ROWS if case.operation == 'stream')
        session = mock.Mock()
        actions = []

        def counted(_pid, action, *, allow_idle=False):
            actions.append('enable idle' if allow_idle else 'enable')
            action()
            actions.append('disable')
            return counter.Window(2, .5, 200)

        def settle(_cpu, idle=None, **_options):
            actions.append('armed settle' if idle is None else 'final settle')
            return .2

        with mock.patch.object(counter, 'counted', side_effect=counted), \
             mock.patch.object(counter, 'settle', side_effect=settle), \
             mock.patch.object(pb.time, 'sleep', side_effect=lambda _: actions.append('idle')):
            pb.headline_stream_counts(session, case, lambda: actions.append('chunks'))
        self.assertEqual(actions, ['armed settle', 'enable idle', 'idle', 'disable',
                                   'enable', 'chunks', 'final settle', 'disable'])
        session.engine.keys.assert_called_once_with(['-k', 'F9'])

    def test_armed_settle_waits_for_stability_and_stops_at_its_deadline(self):
        counter = pb.headline_counters
        for rates, target, outcome in [([1, .1, .1, .1, .1], None, .1),
                                       ([2, 2, .2, .2, .2, .2], .2, .2),
                                       ([2] * 10, .1, None)]:
            with self.subTest(rates=rates, target=target):
                clock = [0]
                cumulative = iter([0] + [sum(rates[:idx]) * .5 for idx in range(1, len(rates) + 1)])

                def sleep(seconds):
                    clock[0] += seconds

                with mock.patch.object(counter.time, 'monotonic', side_effect=lambda: clock[0]), \
                     mock.patch.object(counter.time, 'sleep', side_effect=sleep):
                    if outcome is None:
                        with self.assertRaisesRegex(TimeoutError, 'did not settle'):
                            counter.settle(lambda: next(cumulative), target, timeout=3)
                        self.assertEqual(clock[0], 3)
                    else:
                        got = counter.settle(lambda: next(cumulative), target, timeout=4)
                        self.assertAlmostEqual(got, outcome)
                        self.assertGreaterEqual(clock[0], 2.5)

    def test_p99_requires_200_overlapping_keys(self):
        for n in (199, 200):
            with self.subTest(n=n):
                metrics = headline.key_metrics(list(range(1, n + 1)))
                self.assertEqual((metrics['key_count'], metrics['key_max']), (n, n))
                self.assertEqual(metrics['key_p99'], 198 if n == 200 else None)

    def test_only_release_headline_wins_can_be_promoted(self):
        case = headline.ROWS[0]
        gnu, romacs = [headline.figures([{'wall': wall, 'instructions': count, 'check': 20}])
                       for wall, count in ((1, 100), (.1, 10))]
        made = results([pb.headline_row(case, 1, {'gnu': gnu, 'romacs': romacs})])
        made['meta']['romacs_profile'] = 'gate'
        self.assertEqual(list(readme.wins(made)), [])
        made['meta']['romacs_profile'] = 'release'
        self.assertEqual(len(list(readme.wins(made))), 1)

    def test_gui_cleanup_escalates_promptly_on_a_stuck_editor(self):
        session = mock.Mock()
        editor = session.engine.process
        editor.poll.return_value = None
        editor.wait.side_effect = subprocess.TimeoutExpired('editor', 3)
        pb.headline_stop(session)
        editor.terminate.assert_called_once_with()
        editor.wait.assert_called_once_with(timeout=3)
        editor.kill.assert_called_once_with()
        session.stop.assert_called_once_with()


class Members(unittest.TestCase):
    def test_reported_errors_are_found_and_ordinary_output_is_not(self):
        output = ('Window size: 23 x 80\nIn toplevel form:\nelb-smie.el:12:1: Warning: unused\n'
                  "benchmarks/elb-smie.el: Error: Symbol's function definition is void: read-positioning-symbols\n"
                  'Error running: (wrong-type-argument)\n')
        self.assertEqual(pb.ELB_ERROR.findall(output),
                         ["Error: Symbol's function definition is void: read-positioning-symbols",
                          'Error running: (wrong-type-argument)'])
        self.assertEqual(pb.ELB_ERROR.findall('Window size: 23 x 80\nPERFBENCH (:workload elb)\n'), [])

    def test_a_timeout_names_no_directories(self):
        with self.assertRaises(pb.Refused) as refused:
            pb.run(['sh', '-c', 'sleep 5', '/home/Some User/tree/perfbench.el'], None, None, .1)
        self.assertNotIn('Some User', str(refused.exception))
        self.assertIn('perfbench.el', str(refused.exception))

    def test_a_member_is_its_medians_less_the_setup(self):
        got = pb.elb_member([sample(110, 2.0), sample(130, 1.0), sample(120, 3.0)], 100)
        self.assertEqual((got['instructions'], got['wall']), (20, 2.0))

    def test_a_count_not_above_the_setup_has_no_instructions_figure(self):
        got = pb.elb_member([sample(90, 1e-5)], 100)
        self.assertEqual((got['instructions'], got['wall']), (None, 1e-5))
        self.assertIn('-10', pb.elb_note({'gnu_native': got}))

    def test_a_missing_or_erring_member_has_no_figures_and_says_why(self):
        missing = pb.elb_member('no elb-scroll-entry after loading the suite', 100)
        erring = pb.elb_member([sample(110, .1), sample(110, .1, ['x.el: Error: void'])], 100)
        for got in (missing, erring):
            self.assertEqual((got['instructions'], got['wall']), (None, None))
        self.assertIn('Error: void', erring['failed'])
        self.assertEqual(pb.elb_note({'gnu': {'wall': 1}, 'romacs': missing}),
                         'Romacs: no elb-scroll-entry after loading the suite')

    def test_an_engine_refusing_the_suite_leaves_the_others_their_rows(self):
        class Batch:
            def once(self, engine, workload, skip=False, extra=None):
                if engine == 'romacs':
                    raise pb.Refused('romacs: no result from elb-prepare')
                return {'check': ['fibn'], 'instructions': 100}
        gnu, romacs = (pb.elb_column(Batch(), engine, {}, 3) for engine in ('gnu', 'romacs'))
        self.assertEqual((gnu['entries'], gnu['setup']), (['fibn'], 100))
        got = pb.elb_member(pb.elb_samples(None, Batch(), romacs, 'fibn'), romacs.get('setup'))
        self.assertEqual((got['instructions'], got['wall']), (None, None))
        self.assertIn('no result from elb-prepare', got['failed'])

    def test_the_geometric_mean_names_the_members_it_leaves_out(self):
        rows = [member_row('a', {'instructions': 100, 'wall': 1.0}, {'instructions': 50, 'wall': .5},
                           {'instructions': 25, 'wall': 4.0}),
                member_row('b', {'instructions': 400, 'wall': 4.0}, {'instructions': 200, 'wall': 2.0},
                           {'instructions': 100, 'wall': 1.0}, load=9.0),
                member_row('fibn', {'instructions': 100, 'wall': 1.0}, {'instructions': None, 'wall': 1e-5},
                           {'instructions': 100, 'wall': 1.0}),
                member_row('scroll', {'instructions': 9, 'wall': 9.0}, {'instructions': 9, 'wall': 9.0},
                           {'instructions': None, 'wall': None, 'failed': 'no entry'})]
        mean = pb.elb_geomean_row(rows, ['gnu', 'gnu_native', 'romacs', 'neomacs'], 3)
        self.assertAlmostEqual(mean['gnu']['wall'], 4 ** (1 / 3))
        self.assertAlmostEqual(mean['romacs']['wall'], 4 ** (1 / 3))
        self.assertNotIn('gnu_native', mean)  # the median covers that column
        self.assertIn('against GNU .elc', mean['note'])
        self.assertIn('3 of 4', mean['note'])
        self.assertIn('left out: scroll', mean['note'])
        self.assertEqual(mean['load'], 9.0)

    def test_load_refuses_the_native_wall_too(self):
        made = member_row('a', {'wall': 1.0}, {'wall': .5}, {'wall': 2.0}, load=12)
        pb.gate_walls([made], 8)
        self.assertEqual([made[c].get('wall') for c in ('gnu', 'gnu_native', 'romacs')], [None] * 3)
        self.assertEqual(made['gnu_native']['wall_refused'], .5)

    def test_ratios_are_romacs_over_each_gnu(self):
        made = pb.with_ratios([member_row('a', {'wall': 1.0}, {'wall': .5}, {'wall': 2.0})], None)[0]
        self.assertEqual((made['wall_ratio'], made['native_wall_ratio']), (2.0, 4.0))


class Memory(unittest.TestCase):
    def test_a_limited_run_cannot_allocate_past_its_limit(self):
        grow = ['python3', '-c', 'x = bytearray(2 << 30); print("allocated")']
        output, _, _ = pb.run(grow, dict(os.environ), None, 60, memory=1 << 30)
        self.assertIn('MemoryError', output)
        self.assertIn('allocated', pb.run(grow, dict(os.environ), None, 60)[0])


    def test_neomacs_compiling_a_workload_file_is_limited_too(self):
        seen = []
        self.addCleanup(setattr, pb, 'run', pb.run)
        pb.run = lambda *a, **k: seen.append(k.get('memory')) or ('', 0, 0)
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / 'm.el'
            source.write_text('')
            ctx = type('Ctx', (), {'work': Path(directory), 'engines': {'neomacs': 'n'}, 'memory': {'neomacs': 7}})
            pb.neomacs_compiled(ctx, type('Batch', (), {'env': {'neomacs': {}}}), source)
        self.assertEqual(seen, [7])


class GnuEngine(unittest.TestCase):
    def fake(self, directory, commit):
        path = Path(directory) / 'emacs'
        path.write_text(f'#!/bin/sh\necho \'noise\'\necho \'("32.0.50" {commit} t)\'\n')
        path.chmod(0o755)
        return str(path)

    def test_the_build_records_what_an_upgrade_would_move(self):
        self.addCleanup(setattr, pb, 'package_of', pb.package_of)
        pb.package_of = lambda _: 'emacs-x 1-1'
        with tempfile.TemporaryDirectory() as directory:
            build = pb.gnu_build(self.fake(directory, '"abc"'))
        self.assertEqual((build['version'], build['commit'], build['native'], build['package']),
                         ('32.0.50', 'abc', True, 'emacs-x 1-1'))
        self.assertEqual(len(build['sha256']), 64)

    def test_a_build_with_no_commit_or_package_is_still_read(self):
        self.addCleanup(setattr, pb, 'package_of', pb.package_of)
        pb.package_of = lambda _: None
        with tempfile.TemporaryDirectory() as directory:
            build = pb.gnu_build(self.fake(directory, 'nil'))
        self.assertIsNone(build['commit'])
        meta = {'gnu_build': build, 'fixtures': {'commit': 'b' * 40}}
        self.assertIn('the installed GNU Emacs 32.0.50, natively compiled', readme.gnu_engine(meta))

    def test_the_header_names_engine_commit_package_and_the_pinned_inputs(self):
        meta = {'gnu_build': {'version': '32.0.50', 'commit': 'c' * 40, 'package': 'emacs-x 1-1', 'native': True},
                'fixtures': {'commit': 'b' * 40}}
        text = readme.gnu_engine(meta)
        for part in ('32.0.50', '`cccccccc`', 'emacs-x 1-1', 'natively compiled', 'inputs are pinned at `bbbbbbbb`'):
            self.assertIn(part, text)

    def test_the_pinned_oracle_is_named_pinned(self):
        meta = {'gnu_build': {'version': '32.0.50', 'commit': 'b' * 40, 'package': None, 'native': True},
                'fixtures': {'commit': 'b' * 40}}
        self.assertEqual(readme.gnu_engine(meta), 'GNU Emacs 32.0.50 pinned at commit `bbbbbbbb`, natively compiled,'
                                                  ' the inputs pinned there too')

    def test_a_run_from_before_keeps_its_pinned_wording(self):
        self.assertEqual(readme.gnu_engine({'fixtures': {'commit': 'b' * 40}}), 'pinned GNU Emacs `bbbbbbbb`')

    def test_a_missing_package_manager_is_no_failure(self):
        self.addCleanup(setattr, pb.subprocess, 'run', pb.subprocess.run)

        def absent(*_, **__):
            raise FileNotFoundError('pacman')
        pb.subprocess.run = absent
        self.assertIsNone(pb.package_of('/usr/bin/emacs'))


class Session(unittest.TestCase):
    def test_a_row_that_fails_costs_that_row_and_leaves_the_session_usable(self):
        sent = []
        session = type('S', (), {'engine': type('E', (), {'keys': staticmethod(sent.append), 'name': 'gnu'}),
                                 'stopped': None, 'ask': staticmethod(lambda *_: True)})

        def fail():
            raise TimeoutError('no result')
        got = pb.session_row(session, 'x', fail, pb.RECOVER)
        self.assertEqual((got['wall'], got['block']), (None, None))
        self.assertIn('no result', got['failed'])
        self.assertEqual(len(sent), 3)
        self.assertIsNone(session.stopped)

    def test_a_failed_row_runs_its_recovery(self):
        asked = []
        session = type('S', (), {'engine': type('E', (), {'keys': staticmethod(lambda _: None), 'name': 'gnu'}),
                                 'stopped': None, 'ask': staticmethod(lambda form, *_: asked.append(form))})

        def fail():
            raise TimeoutError('no result')
        pb.session_row(session, 'theme switch cycled', fail, '(perfbench-session-abort (quote theme-cycle))')
        self.assertEqual(asked, ['(perfbench-session-abort (quote theme-cycle))'])

    def test_a_dead_engine_stops_the_session_without_losing_the_group(self):
        def dead(*_):
            raise RuntimeError('editor exited')
        session = type('S', (), {'engine': type('E', (), {'keys': staticmethod(lambda _: None), 'name': 'romacs'}),
                                 'stopped': None, 'ask': staticmethod(dead)})
        got = pb.session_row(session, 'x', dead, pb.RECOVER)
        self.assertIn('editor exited', got['failed'])
        self.assertIn('stopped answering in x', session.stopped)

    def test_a_refusal_and_a_lisp_error_are_a_row_failing_not_the_group(self):
        session = type('S', (), {'engine': type('E', (), {'keys': staticmethod(lambda _: None), 'name': 'gnu'}),
                                 'stopped': None, 'ask': staticmethod(lambda *_: None)})
        for error in (pb.Refused('rounds differ'), pb.parity_live.LispError('gnu', 'form', 'void')):
            def fail():
                raise error
            self.assertIn('not run', pb.session_row(session, 'x', fail, pb.RECOVER)['failed'])

    def test_rounds_that_made_different_things_are_no_sample(self):
        samples = [{'wall': 1.0, 'block': 1.0, 'instructions': 1}] * 3
        self.assertEqual(pb.session_medians(samples, [2000, 2000, 2000])['check'], 2000)
        with self.assertRaises(pb.Refused):
            pb.session_medians(samples, [0, 0, 2000])

    def test_a_thread_name_cut_mid_character_is_read(self):
        session = pb.Session.__new__(pb.Session)
        session.ask = lambda *_: None
        session.engine = type('E', (), {'process': type('P', (), {'pid': 1})})
        real = pb.subprocess.Popen

        def popen(argv, **kwargs):
            line = rb"import sys,time; sys.stderr.buffer.write(b'caf\xd2-1,12,,instructions:u,5,100.00,,\n'); time.sleep(5)"
            return real(['python3', '-c', line.decode()], **kwargs)
        self.addCleanup(setattr, pb.subprocess, 'Popen', real)
        pb.subprocess.Popen = popen
        instructions, _ = session.counted(lambda: None, 1)
        self.assertEqual(instructions, 12)

    def test_a_failed_act_still_stops_the_counter(self):
        real = pb.subprocess.Popen
        started = []

        def popen(*args, **kwargs):
            started.append(real(['sleep', '30'], stderr=subprocess.PIPE, text=True))
            return started[-1]
        self.addCleanup(setattr, pb.subprocess, 'Popen', real)
        pb.subprocess.Popen = popen
        session = pb.Session.__new__(pb.Session)
        session.ask = lambda *_: None
        session.engine = type('E', (), {'process': type('P', (), {'pid': 1})})

        def fail():
            raise TimeoutError('no result')
        with self.assertRaises(TimeoutError):
            session.counted(fail, 1)
        self.assertIsNotNone(started[0].poll())

    def test_a_session_that_stops_answering_costs_the_rows_after_it_at_once(self):
        def silent(*_):
            raise TimeoutError('no answer')
        session = type('S', (), {'engine': type('E', (), {'keys': staticmethod(lambda _: None), 'name': 'romacs'}),
                                 'stopped': None, 'ask': staticmethod(silent)})
        pb.session_row(session, 'x', silent, pb.RECOVER)
        self.assertIn('stopped answering in x', session.stopped)
        ran = []
        got = pb.session_row(session, 'y', lambda: ran.append(1), pb.RECOVER)
        self.assertEqual(ran, [])
        self.assertIn('stopped answering in x', got['failed'])

    def test_load_refuses_block_with_wall(self):
        made = pb.row('session x', 'session', 'run', {'wall': 1.0, 'block': .5}, {'wall': 2.0, 'block': .1}, 3)
        made['load'] = 12
        pb.gate_walls([made], 8)
        self.assertIsNone(made['romacs'].get('block'))
        self.assertEqual(made['romacs']['block_refused'], .1)

    def rows(self):
        made = [pb.row('session vc-dir', 'session', 'run', {'wall': 1.0, 'block': 1.0, 'instructions': 100},
                       {'wall': .5, 'block': .1, 'instructions': 500}, 3)]
        return results(made)

    def test_a_block_ratio_is_given(self):
        self.assertEqual(self.rows()['rows'][0]['block_ratio'], .1)

    def test_a_session_win_is_read_by_wall_and_block_not_instructions(self):
        got = list(readme.wins(self.rows()))
        self.assertEqual((got[0][1], got[0][2], got[0][3], got[0][4]), ('GNU', 5.0, .5, .1))

    def test_a_session_row_slower_on_wall_is_no_win_whatever_its_block(self):
        made = results([pb.row('session vc-dir', 'session', 'run', {'wall': 1.0, 'block': 1.0}, {'wall': 2.0, 'block': .1}, 3)])
        self.assertEqual(list(readme.wins(made)), [])

    def test_its_table_is_its_own(self):
        made = self.rows()
        made['rows'].append(pb.row('startup', 'batch', 'run', {'wall': 1.0}, {'wall': 1.0}, 3))
        pb.with_ratios(made['rows'], None)
        self.assertNotIn('vc-dir', readme.section(made))
        text = readme.session_section(made)
        self.assertIn('| vc-dir | run |', text)
        self.assertNotIn('startup', text)

class Catalogue(unittest.TestCase):
    NAMES = [name for name, _ in pb.catalogue()]

    def test_every_row_has_its_own_name_and_no_comma_to_split_it(self):
        self.assertEqual(len(self.NAMES), len(set(self.NAMES)))
        self.assertEqual([n for n in self.NAMES if ',' in n], [])

    def test_no_selection_excludes_headline_and_the_whole_elb_suite(self):
        opt_in = {case.name for case in headline.ROWS} | {name for name, _ in pb.MAIL_ROWS}
        self.assertEqual(pb.selection(None, pb.catalogue()),
                         ([name for name in self.NAMES if name not in opt_in], False))

    def test_areas_pick_their_rows_and_no_others(self):
        chosen, every = pb.selection(['syntax,typing'], pb.catalogue())
        for name in ('key self-insert text', 'syntax-ppss subr.el emacs-lisp-mode', 'key in the middle xdisp.c c-ts-mode'):
            self.assertIn(name, chosen)
        self.assertNotIn('prim gethash', chosen)
        self.assertFalse(every)
        self.assertEqual(chosen, [n for n in self.NAMES if n in chosen])

    def test_a_name_or_a_glob_picks_rows(self):
        self.assertEqual(pb.selection(['key C-f text'], pb.catalogue())[0], ['key C-f text'])
        chosen = pb.selection(['*c-ts-mode'], pb.catalogue())[0]
        self.assertTrue(chosen and all(n.endswith('c-ts-mode') for n in chosen))
        self.assertIn('scroll C-v xdisp.c c-ts-mode', chosen)

    def test_a_word_that_names_nothing_stops_the_run(self):
        with self.assertRaises(SystemExit) as stopped:
            pb.selection(['syntax', 'no-such-row'], pb.catalogue())
        self.assertIn('no-such-row', str(stopped.exception))

    def test_elb_asks_for_every_member_and_a_member_by_name_is_kept(self):
        chosen, every = pb.selection(['elb'], pb.catalogue())
        self.assertTrue(every)
        self.assertIn('elb smie', chosen)
        self.assertIn('elb fibn', pb.selection(['elb fibn'], pb.catalogue())[0])

    def test_each_file_and_mode_has_the_rigs_operations_but_one_left_out(self):
        rows = {(op, name, mode) for _, name, _, mode, op, _, _ in pb.syntax_rows()}
        self.assertEqual(len(rows), len(pb.SYNTAX_FILES) * len(pb.SYNTAX_OPS) - 1)
        self.assertNotIn(('font-lock-ensure', 'xdisp.c', 'c-mode'), rows)
        self.assertIn(('font-lock-ensure', 'xdisp.c', 'c-ts-mode'), rows)

    def test_a_glob_of_elb_members_adds_no_member(self):
        chosen, _ = pb.selection(['elb *'], pb.catalogue())
        self.assertNotIn('elb *', chosen)

    def test_only_runners_with_a_row_wanted_run(self):
        steps = pb.plan(None, {'prim gethash', 'key C-f text'}, False)
        self.assertEqual(len(steps), 2)
        self.assertTrue(all(any(n in ('prim gethash', 'key C-f text') for n in names) for names, _ in steps))
        self.assertEqual(len(pb.plan(None, set(self.NAMES), False)),
                         len(pb.BATCH) + len(pb.syntax_rows()) + len(headline.ROWS) + 7)


class Change(unittest.TestCase):
    def test_each_row_changes_against_the_newest_run_that_has_it(self):
        newest = {'rows': [pb.row('a', 'batch', 'run', {}, {'instructions': 200}, 3)]}
        older = {'rows': [pb.row('a', 'batch', 'run', {}, {'instructions': 50}, 3),
                          pb.row('b', 'batch', 'run', {}, {'instructions': 100}, 3)]}
        rows = pb.with_ratios([pb.row('a', 'batch', 'run', {}, {'instructions': 100}, 3),
                               pb.row('b', 'batch', 'run', {}, {'instructions': 50}, 3)], [newest, older])
        self.assertEqual([r['instructions_change'] for r in rows], [-.5, -.5])

    def test_a_figure_refused_before_takes_the_run_before_that(self):
        newest = {'rows': [pb.row('a', 'batch', 'run', {}, {'instructions': 200, 'wall': None}, 3)]}
        older = {'rows': [pb.row('a', 'batch', 'run', {}, {'instructions': 50, 'wall': 2.0}, 3)]}
        made = pb.with_ratios([pb.row('a', 'batch', 'run', {}, {'instructions': 100, 'wall': 1.0}, 3)], [newest, older])[0]
        self.assertEqual((made['instructions_change'], made['wall_change']), (-.5, -.5))

    def test_only_runs_whose_lisp_ran_the_same_way_are_compared(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name, started, lisp in (('a/1', '1', 'compiled store'), ('a/2', '2', 'source'), ('a/3', '3', 'compiled store')):
                (root / name).mkdir(parents=True)
                (root / name / 'results.json').write_text(json.dumps({'meta': {'started': started, 'romacs_lisp': lisp},
                                                                      'rows': []}))
            found = pb.previous_results(root, None, root / 'a/3', 'compiled store')
        self.assertEqual([r['meta']['started'] for r in found], ['1'])

    def test_uncompiled_rows_are_less_the_load_alone(self):
        class Ctx(pb.Context):
            def __init__(self, directory):
                self.runs, self.cache, self.store = 1, Path(directory), None
                self.compared = ('gnu', 'romacs')
                self.log = lambda *_: None

        class Batch:
            once = staticmethod(lambda engine, workload, skip=False, extra=None: {
                'instructions': 10 ** 6 if skip else 10 ** 6 + 300 * pb.MICRO_N, 'seconds': 1.0, 'loaded': [],
                'compiled': set(), 'published': 0})
        with tempfile.TemporaryDirectory() as directory:
            rows = pb.uncompiled_rows(Ctx(directory), Batch, {'uncompiled named call'})
        self.assertEqual(rows[0]['gnu']['instructions'], 300)

    def test_the_tables_refuse_a_run_of_some_rows(self):
        with tempfile.TemporaryDirectory() as directory:
            data = Path(directory) / 'results.json'
            made = results([])
            made['meta']['only'] = ['syntax']
            data.write_text(json.dumps(made))
            with self.assertRaises(SystemExit) as stopped:
                readme.main([str(data), str(Path(directory) / 'README.md')])
        self.assertIn('whole run', str(stopped.exception))


class Source(unittest.TestCase):
    def test_no_function_is_defined_twice(self):
        # A later definition silently replaces an earlier one, and only a live run shows it.
        directory = Path(pb.__file__).resolve().parent
        for path in sorted(directory.glob('*.py')):
            if path.name.startswith('test_'):
                continue
            names = re.findall(r'^def (\w+)\(', path.read_text(), re.M)
            self.assertEqual(sorted({n for n in names if names.count(n) > 1}), [], path.name)


def lead_results(**overrides):
    def made(name, gnu, romacs, group='batch'):
        return pb.row(name, group, 'run', gnu, romacs, 3)
    rows = [made(readme.SYNTAX_XDISP_TS, {'wall': .256}, {'wall': .00163}),
            made(readme.KEY_XDISP_TS, {'wall': .0428}, {'wall': .0025}, 'gui'),
            made(readme.FONTIFY_XDISP_TS, {'wall': 2.01}, {'wall': .749}),
            made(readme.OPEN_XDISP_TS, {'wall': 1.07}, {'wall': .58}, 'session'),
            made(readme.OPEN_HEADER_TS, {'wall': 5.39, 'block': 5.26}, {'wall': 2.59, 'block': .139}, 'session'),
            made(readme.VC_HISTORY, {'wall': 19.0, 'check': '183574 abc'}, {'wall': 3.0, 'key': .005, 'check': '183574 abc'}, 'session'),
            made(readme.FINDFILE_FIDO, {'wall': .171}, {'wall': .115}, 'gui'),
            made(readme.FINDFILE_ROMACS, None, {'wall': .00698}, 'gui')]
    made_results = results(rows)
    made_results['meta'].update(header_bytes=15_600_000, history_commits=183574)
    for name, change in overrides.items():
        change(made_results)
    return made_results


class Lead(unittest.TestCase):
    def test_every_name_in_the_template_is_filled_and_none_is_left(self):
        text = readme.lead_section(lead_results())
        self.assertNotIn('{{', text)
        for part in ('1.63 ms', '256 ms', '157×', '6.98 ms', '171 ms', '24×', '2.5 ms', '42.8 ms', '17×', '139 ms', '5.26 s', '38×', '16 MB'):
            self.assertIn(part, text)

    def test_the_template_keeps_the_names_of_the_draft(self):
        names = set(re.findall(r'\{\{([^{}]+)\}\}', readme.LEAD.read_text()))
        self.assertEqual(names, set(readme.lead_values(lead_results())))

    def test_a_value_the_run_lacks_stops_it_and_says_which(self):
        def refuse(made):
            made['rows'][3]['romacs']['wall_refused'] = made['rows'][3]['romacs'].pop('wall')
        made = lead_results(x=refuse)
        self.assertEqual(readme.lead_missing(made), ['open-xdisp-romacs', 'open-xdisp-speedup'])
        with self.assertRaises(SystemExit) as stopped:
            readme.lead_section(made)
        self.assertIn('open-xdisp-romacs', str(stopped.exception))

    def test_a_refused_value_the_lead_does_not_quote_is_no_failure(self):
        def refuse(made):
            row = pb.row('session vc-dir', 'session', 'run', {'wall_refused': 1.0}, {'wall_refused': 1.0}, 3)
            made['rows'].append(row)
            # Each of these rows' other metrics is quoted by nothing either.
            made['rows'][3]['romacs']['block_refused'] = 1.0
            made['rows'][4]['gnu']['first_refused'] = 1.0
        self.assertEqual(readme.lead_missing(lead_results(x=refuse)), [])

    def test_the_history_row_is_upstream_masters_not_the_pins(self):
        self.assertNotEqual(pb.UPSTREAM, pb.PIN)
        self.assertEqual(len(pb.UPSTREAM), 40)

    def test_a_name_the_filler_does_not_know_is_a_failure_not_a_blank(self):
        self.assertEqual(readme.lead_missing(lead_results(), 'a {{no-such-number}} b'), ['no-such-number'])

    def test_a_log_that_differs_from_gnus_gives_no_commit_count(self):
        def partial(made):
            made['rows'][5]['romacs']['check'] = '2000 def'
        made = lead_results(x=partial)
        self.assertIsNone(readme.commits({r['row']: r for r in made['rows']}, made['meta']['history_commits']))

    def test_a_log_short_of_gits_count_is_no_commit_count_though_both_engines_agree(self):
        made = lead_results()
        self.assertIsNone(readme.commits({r['row']: r for r in made['rows']}, 194171))

    def test_a_run_with_no_lead_rows_lacks_every_lead_value(self):
        self.assertEqual(len(readme.lead_missing(results([]))), len(readme.lead_values(results([]))))

    def test_a_failed_lead_leaves_the_readme_alone(self):
        def refuse(made):
            made['rows'][0]['gnu'].pop('wall')
        with tempfile.TemporaryDirectory() as directory:
            path, data = Path(directory) / 'README.md', Path(directory) / 'results.json'
            original = ('<!-- perfbench-lead-begin -->\nOLD\n<!-- perfbench-lead-end -->\n<!-- perfbench-session-begin -->\nOLD\n'
                        '<!-- perfbench-session-end -->\n')
            path.write_text(original)
            data.write_text(json.dumps(lead_results(x=refuse)))
            with self.assertRaises(SystemExit):
                readme.main([str(data), str(path)])
            self.assertEqual(path.read_text(), original)

    def test_a_run_that_measured_none_of_it_keeps_the_block(self):
        made = results([pb.row('startup', 'batch', 'run', {'wall': 1.0}, {'wall': 1.0}, 3)])
        self.assertFalse(readme.lead_measured(made))
        self.assertTrue(readme.lead_measured(lead_results()))

    def test_load_refuses_first_shown_and_key_with_the_wall(self):
        made = pb.row(readme.VC_HISTORY, 'session', 'run', {'wall': 1.0}, {'wall': 1.0, 'first': .1, 'key': .005}, 3)
        made['load'] = 12
        pb.gate_walls([made], 8)
        self.assertEqual((made['romacs'].get('first'), made['romacs'].get('key')), (None, None))

    def test_a_session_note_gives_first_shown_and_median_key(self):
        made = pb.row(readme.VC_HISTORY, 'session', 'run', {'first': .2, 'key': .02}, {'first': .1, 'key': .005}, 3)
        self.assertEqual(readme.session_extras(made), 'first shown GNU 200 ms, Romacs 100 ms; median key GNU 20 ms, Romacs 5 ms')
        self.assertEqual(readme.session_extras(pb.row('r', 'session', 'run', {}, {}, 3)), '')
        moded = pb.row('r', 'session', 'run', {'detail': 'c-mode'}, {'detail': 'c-ts-mode'}, 3)
        self.assertEqual(readme.session_extras(moded), 'mode GNU c-mode, Romacs c-ts-mode')

    def test_the_generated_header_is_the_same_every_time_and_about_its_size(self):
        text = pb.generated_header(1200)
        self.assertEqual(text, pb.generated_header(1200))
        self.assertEqual(text.count('\n'), 1200)
        self.assertIn('#define REG_000000_CNTL__FIELD_01_MASK', text)
        self.assertGreater(len(pb.generated_header(pb.HEADER_LINES)), 13_000_000)

    def test_each_engine_has_themes_enough_for_its_rows(self):
        for cycle, visits in pb.SESSION_THEMES.values():
            self.assertGreaterEqual(len(cycle), 2)
            self.assertGreaterEqual(len(visits), 3)
            self.assertEqual(set(cycle) & set(visits), set())


class Markdown(unittest.TestCase):
    def test_a_table_head_has_a_rule_as_wide_as_itself(self):
        self.assertEqual(readme.header('| a | b |'), ['| a | b |', '| --- | --- |'])

    def test_every_table_row_is_as_wide_as_its_head(self):
        rows = [pb.row('startup', 'batch', 'run', {'wall': 1.0}, {'wall': 1.0}, 3, 'a | b'),
                pb.row('session x', 'session', 'run', {'wall': 1.0}, {'wall': 1.0}, 3, 'c | d'),
                member_row('fibn', {'wall': 1.0}, {'wall': 1.0}, {'wall': 1.0})]
        rows[2]['note'] = 'e | f'
        made = results(rows)
        for text in (readme.section(made), readme.session_section(made), readme.elb_section(made)):
            table = [re.split(r'(?<!\\)\|', line) for line in text.splitlines() if line.startswith('|')]
            self.assertGreater(len(table), 2)
            self.assertEqual({len(line) for line in table}, {len(table[0])}, text)

    def test_no_org_markup_is_left_in_what_it_writes(self):
        made = lead_results()
        made['meta'].update(gnu_build={'version': '32', 'commit': 'c' * 40, 'native': True},
                            install={'files': 100, 'not_compiled': 3})
        for text in (readme.section(made), readme.session_section(made), readme.elb_section(made), readme.headlines(made),
                     readme.lead_section(made)):
            self.assertNotRegex(text, r'(?m)~[0-9a-f]{8}~|^\|-$|^#\+|(?<![\w`])=[-.a-z]+=')

    def test_a_block_marker_is_a_comment_a_page_does_not_show(self):
        for begin, end in readme.BLOCKS.values():
            self.assertRegex(begin, r'^<!-- perfbench-[a-z]+-begin -->$')
            self.assertRegex(end, r'^<!-- perfbench-[a-z]+-end -->$')

    def test_the_readme_opens_with_its_title_and_comparison_section(self):
        text = (pb.REPO / 'README.md').read_text()
        lines = text.splitlines()
        self.assertEqual(lines[0], '# Romacs')
        self.assertIn('[Benchmarks](#benchmarks)', text)
        self.assertIn('\n## Benchmarks\n\n### Romacs vs other Emacsen\n\n| Task', text)
        self.assertTrue(any(line.endswith('](doc/benchmarks.md)') for line in lines))
        page = (pb.REPO / 'doc/benchmarks.md').read_text()
        self.assertIn('](../README.md#romacs-vs-other-emacsen)', page)

    def test_the_lead_goes_to_the_benchmarks_page(self):
        page = 'doc/benchmarks.md'
        self.assertIn(page, readme.DEFAULT_FILES)
        text = (pb.REPO / page).read_text()
        self.assertIn('new table', readme.replace(text, 'lead', 'new table'))


def installation(prefix, commit='c' * 40):
    """PREFIX laid out as an install lays out a build: bin/ and share/romacs,
    and links to both at its root, as `current' names them."""
    share = prefix / 'share/romacs'
    for tree in ('lisp', 'etc', 'assets/fonts'):
        (share / tree).mkdir(parents=True)
    (share / 'lisp/bundled.json').write_text('{}')
    (share / 'etc/romacs-runtime-epoch.d').mkdir()
    (share / 'etc/romacs-runtime-epoch.d/2026-11-26-perfbench-fixture').write_text('Fixture contract\n')
    (share / 'assets/fonts/a.ttf').write_text('font')
    (prefix / 'bin').mkdir()
    # Refuses as the binary does when a tree is not where it runs.
    binary = prefix / 'bin/romacs-vm-gui'
    binary.write_text('#!/bin/sh\n'
                      'for tree in lisp etc; do\n'
                      '  [ -d "$ROMACS_RUNTIME_ROOT/$tree" ] || '
                      '{ echo "romacs: no usable runtime tree: no $tree" >&2; exit 2; }\n'
                      'done\n'
                      'echo \'{"files": 1, "source_only": [], "errors": [], "store_bytes": 7}\'\n')
    binary.chmod(0o755)
    for name in ('lisp', 'etc', 'assets'):
        (prefix / name).symlink_to('share/romacs/' + name)
    (prefix / 'romacs-vm-gui').symlink_to('bin/romacs-vm-gui')
    (prefix / 'build.json').write_text(json.dumps({'commit': commit}))
    return prefix / 'romacs-vm-gui'


class Installation(unittest.TestCase):
    def args(self, romacs, runtime=None):
        return type('Args', (), {'romacs': str(romacs), 'runtime': runtime, 'commit': None})

    def test_an_installed_binary_named_through_its_link_finds_its_tree_and_commit(self):
        with tempfile.TemporaryDirectory() as directory, mock.patch.dict(os.environ):
            os.environ.pop('ROMACS_RUNTIME_ROOT', None)
            current = installation(Path(directory) / 'build')
            args = self.args(current)
            self.assertEqual(pb.runtime_of(args), (Path(directory) / 'build/share/romacs').resolve())
            self.assertEqual(pb.commit_of(args), 'c' * 40)

    def test_a_staged_installation_holds_each_tree_not_a_link_to_one(self):
        with tempfile.TemporaryDirectory() as directory:
            prefix = Path(directory) / 'build'
            binary = installation(prefix).resolve()
            cache = Path(directory) / 'cache'
            cache.mkdir()
            with contextlib.redirect_stdout(io.StringIO()):  # --runtime naming the root of links
                staged, made = pb.stage_install(cache, binary, prefix)
            for tree in pb.INSTALL_TREES:
                self.assertTrue((staged.parent / tree).is_dir() and not (staged.parent / tree).is_symlink(), tree)
            self.assertTrue((staged.parent / 'assets/fonts/a.ttf').is_file())
            self.assertEqual(made['files'], 1)

    def test_a_compile_with_no_report_fails_with_what_it_said(self):
        with self.assertRaisesRegex(SystemExit, r'\(2\), with no report:\nromacs: no usable runtime tree'):
            pb.compile_report(2, '', 'romacs: no usable runtime tree: x')
        with self.assertRaisesRegex(SystemExit, r'\(1\)'):
            pb.compile_report(1, '{"files": 1}', 'boom')
        with self.assertRaisesRegex(SystemExit, 'not json'):
            pb.compile_report(0, 'not json', 'not json')
        self.assertEqual(pb.compile_report(2, 'compiling\n{"files": 3}\n', ''), {'files': 3})


class Ratio(unittest.TestCase):
    def test_a_count_swallowed_by_its_floor_has_no_ratio(self):
        self.assertEqual(pb.ratio(1, 2), .5)
        for romacs, gnu in ((-1, 2), (1, -2), (-1, -2), (0, 2), (1, 0), (None, 2), (1, None)):
            self.assertIsNone(pb.ratio(romacs, gnu))


class Medians(unittest.TestCase):
    def rows(self):
        made = [member_row(name, {'instructions': 100, 'wall': 1.0}, {'instructions': native, 'wall': 1.0},
                           {'instructions': 200, 'wall': 2.0}) for name, native in (('a', 100), ('b', 50), ('c', 1))]
        return made + [pb.elb_median_row(made, 3)]

    def test_a_near_zero_member_does_not_decide_the_native_summary(self):
        rows = pb.with_ratios(self.rows(), None)
        summary = rows[-1]
        self.assertEqual(summary['native_instructions_ratio'], 4.0)  # of 2, 4 and 200
        self.assertEqual(summary['instructions_ratio'], 2.0)
        self.assertIn('median', summary['note'])
        self.assertIn('GNU native 3', summary['note'])

    def test_a_ratio_no_member_has_has_no_median(self):
        self.assertIsNone(pb.with_ratios(self.rows(), None)[-1]['neomacs_instructions_ratio'])


class Engine(unittest.TestCase):
    def test_a_failed_start_leaves_nothing_running(self):
        started = []
        class Failing(pb.parity_live.Engine):
            def launch(self, tools):
                started.append(subprocess.Popen(['sleep', '60']))
                self.processes.append(started[-1])
                raise TimeoutError('no init')
        with tempfile.TemporaryDirectory() as directory:
            engine = Failing('neomacs', [], Path(directory), None, {}, 1)
            with self.assertRaises(TimeoutError):
                engine.start('tools')
        self.assertIsNotNone(started[0].poll())
        self.assertEqual(engine.processes, [])


class Launch(unittest.TestCase):
    # A recorded run's `perf script -F comm,period' and `perf report --stats', cut short.
    SCRIPT = ('         python3    1000000 \n'
              '      llvmpipe-0    1000000 \n'
              '    gpu adapters    1000000 \n'
              '      llvmpipe-1    1000000 \n'
              '    gpu adapters    1000000 \n')
    STATS = ('\nAggregated stats:\n'
             '               TOTAL events:       1316\n'
             '              SAMPLE events:       1284  (97.6%)\n'
             'instructions:u stats:\n'
             '              SAMPLE events:       1284\n')

    def test_llvmpipes_samples_come_off_the_whole_count(self):
        self.assertEqual(pb.less_llvmpipe(5_400_000, self.SCRIPT, self.STATS), 3_400_000)
        self.assertEqual(pb.less_llvmpipe(5_400_000, self.SCRIPT.replace('llvmpipe', 'glycin'), self.STATS),
                         5_400_000)

    def test_no_count_a_throttled_or_lost_sample_and_no_sample_are_no_figure(self):
        self.assertIsNone(pb.less_llvmpipe(None, self.SCRIPT, self.STATS))
        for line in ('            THROTTLE events:        175  ( 3.5%)', '        LOST_SAMPLES events:          8  ( 0.2%)'):
            self.assertIsNone(pb.less_llvmpipe(5_400_000, self.SCRIPT, self.STATS + line + '\n'))
        self.assertIsNone(pb.less_llvmpipe(5_400_000, '', self.STATS))

    def test_only_engines_that_render_through_gl_are_recorded(self):
        self.assertEqual(pb.GL_ENGINES, {'romacs', 'neomacs'})
        self.assertEqual(pb.recorded(['emacs'], 's')[:2], ['perf', 'stat'])
        self.assertEqual(pb.recorded(['emacs'], 's', 'd')[:2], ['perf', 'record'])

    @unittest.skipUnless(shutil.which('perf'), 'no perf')
    def test_a_recorded_run_and_a_stat_run_are_counted(self):
        for recorded in (True, False):
            with tempfile.TemporaryDirectory() as directory:
                stat = Path(directory) / 'launch.stat'
                data = Path(directory) / 'launch.data' if recorded else None
                ran = subprocess.run(pb.recorded([sys.executable, '-c', 'sum(range(10 ** 6))'], stat, data),
                                     capture_output=True, text=True, timeout=60)
                self.assertEqual(ran.returncode, 0, ran.stderr)
                counted = pb.recorded_instructions(stat, data)
                self.assertGreater(counted, 0)
                self.assertEqual(counted, pb.stat_instructions(stat.read_text()))  # no llvmpipe thread


class Neomacs(unittest.TestCase):
    def test_its_subprocess_failures_stay_its_own(self):
        ctx = pb.Context.__new__(pb.Context)
        ctx.log = lambda *_: None
        for error in (subprocess.TimeoutExpired('x', 1), subprocess.CalledProcessError(1, 'x'), pb.Refused('x')):
            def fail():
                raise error
            self.assertIn('not run', ctx.attempt('neomacs', fail)['failed'])
            with self.assertRaises(type(error)):
                ctx.attempt('romacs', fail)

    def test_its_failed_compile_keeps_the_other_engines_micro_rows(self):
        class Ctx(pb.Context):
            def __init__(self, directory):
                self.runs, self.cache, self.store = 1, Path(directory), None
                self.gnu_build = {'sha256': 'f' * 64}
                self.engines = {'gnu': 'g', 'romacs': 'r', 'neomacs': 'n'}
                self.compared = tuple(self.engines)
                self.log = lambda *_: None

        class Batch:
            env = {'gnu': {}}
            once = staticmethod(lambda engine, *_, **__: {'instructions': 10 ** 7, 'seconds': 1.0, 'loaded': [],
                                                          'compiled': set(), 'published': 0})
        self.addCleanup(setattr, pb, 'run', pb.run)
        self.addCleanup(setattr, pb, 'neomacs_compiled', pb.neomacs_compiled)
        pb.run = lambda *_, **__: ('', 0, 0)

        def refused(*_):
            raise pb.Refused('compile timed out')
        pb.neomacs_compiled = refused
        with tempfile.TemporaryDirectory() as directory:
            rows = pb.micro_rows(Ctx(directory), Batch, {name for name, _ in pb.MICRO})
        self.assertEqual(len(rows), len(pb.MICRO))
        self.assertIsNotNone(rows[0]['gnu']['instructions'])
        self.assertIn('not run: compile timed out', rows[0]['neomacs']['failed'])

    def test_a_row_it_cannot_run_says_why_and_keeps_its_row(self):
        made = pb.row('r', 'batch', 'run', {'wall': 1.0, 'check': 3}, {'wall': 1.0, 'check': 3}, 3, 'n')
        pb.with_neomacs(made, {'gnu': made['gnu'], 'neomacs': {'instructions': None, 'wall': None, 'failed': 'not run: x'}})
        self.assertIn('neomacs: not run: x', made['note'])
        self.assertIsNone(pb.with_ratios([made], None)[0]['neomacs_wall_ratio'])

    def test_a_different_result_is_said(self):
        made = pb.row('r', 'batch', 'run', {'check': 3}, {'check': 3}, 3, 'n')
        pb.with_neomacs(made, {'gnu': made['gnu'], 'neomacs': {'check': 4}})
        self.assertIn('neomacs result differs: 4', made['note'])

    def test_the_same_result_says_nothing_and_no_run_changes_nothing(self):
        made = pb.row('r', 'batch', 'run', {'check': 3}, {'check': 3}, 3, 'n')
        pb.with_neomacs(made, {'gnu': made['gnu'], 'neomacs': {'check': 3}})
        self.assertEqual(made['note'], 'n')
        other = pb.row('r', 'batch', 'run', {}, {}, 3, 'n')
        self.assertNotIn('neomacs', pb.with_neomacs(other, {'gnu': {}}))

    def test_the_build_names_the_program_a_wrapper_runs(self):
        with tempfile.TemporaryDirectory() as directory:
            program = Path(directory) / '.neomacs-wrapped'
            program.write_text('#!/bin/sh\necho Neomacs 1.2\n')
            program.chmod(0o755)
            wrapper = Path(directory) / 'neomacs'
            wrapper.write_text(f'#!/bin/sh\nexec -a "$0" "{program}" "$@"\n')
            wrapper.chmod(0o755)
            args = type('Args', (), {'neomacs': str(wrapper), 'neomacs_commit': 'abc'})
            build = pb.neomacs_build(args)
        self.assertEqual((build['program'], build['version'], build['commit']), (str(program), 'Neomacs 1.2', 'abc'))


class World(unittest.TestCase):
    def batch(self, boots):
        batch = pb.Batch.__new__(pb.Batch)
        batch.ctx, batch.env, batch.world_ceiling = None, {'romacs': {}}, 100
        self.addCleanup(setattr, pb, 'boot_instructions', pb.boot_instructions)
        self.addCleanup(setattr, pb, 'wait_for_world', pb.wait_for_world)
        pb.boot_instructions = lambda *_: boots
        self.waited = []
        pb.wait_for_world = lambda *a: self.waited.append(a)
        return batch

    def test_a_run_that_left_the_world_stale_is_refused_after_it_returns(self):
        with self.assertRaises(pb.Refused):
            self.batch(10 ** 6).check_world('romacs')
        self.assertEqual(len(self.waited), 1)

    def test_a_held_world_and_other_engines_pass(self):
        self.batch(50).check_world('romacs')
        self.batch(10 ** 6).check_world('neomacs')
        self.assertEqual(self.waited, [])


class Batch(unittest.TestCase):
    def workload(self, gnu, romacs):
        batch = pb.Batch.__new__(pb.Batch)
        ctx = type('Ctx', (), {'runs': 3, 'compared': ('gnu', 'romacs'), 'attempt': staticmethod(lambda _, f: f()),
                               'romacs_note': staticmethod(lambda _: 'Romacs: source')})
        batch.ctx = ctx
        batch.figures = lambda engine, *_: {'gnu': gnu, 'romacs': romacs}[engine]
        return batch.workload('r', 'w')

    def test_a_count_of_zero_or_less_has_no_figure_and_says_so(self):
        for count in (0, -5):
            made = self.workload({'instructions': 100, 'wall': 1.0, 'check': 1, 'samples': []},
                                 {'instructions': count, 'wall': 1.0, 'check': 1, 'samples': []})
            self.assertIsNone(made['romacs']['instructions'])
            self.assertIn('not above the setup run', made['note'])


class FirstUse(unittest.TestCase):
    def test_what_a_first_use_compiled_is_said_and_is_outside_the_figures(self):
        batch = pb.Batch.__new__(pb.Batch)
        batch.ctx = type('Ctx', (), {'runs': 1, 'store': Path('/s')})
        batch.setups, batch.warmed = {}, set()
        made = []

        def once(engine, workload, skip=False, extra=None):
            made.append(skip)
            first = len(made) == 1
            return {'instructions': 10 ** 9 if first else 100 if not skip else 40, 'seconds': 1.0, 'check': 1,
                    'published': 25 if first else 0, 'loaded': [], 'compiled': set()}
        batch.once = once
        figures = batch.figures('romacs', 'eshell-commands')
        self.assertEqual((figures['instructions'], figures['first_use']), (60, 25))
        made.clear()
        self.assertEqual(batch.figures('gnu', 'eshell-commands')['first_use'], 0)
        self.assertEqual(len(made), 2)


class Setup(unittest.TestCase):
    def test_rows_with_one_setup_share_its_runs_and_a_first_use_per_mode(self):
        batch = pb.Batch.__new__(pb.Batch)
        batch.ctx = type('Ctx', (), {'runs': 3, 'store': Path('/s')})
        batch.setups, batch.warmed = {}, set()
        made = []

        def once(engine, workload, skip=False, extra=None):
            made.append((engine, skip))
            return {'instructions': 40 if skip else 100, 'seconds': 1.0, 'check': 1, 'published': 0}
        batch.once = once
        mode = {'PERFBENCH_MODE': 'c-mode'}
        for op in ('key', 'scan-lists'):
            figures = batch.figures('romacs', 'syntax', dict(mode, PERFBENCH_OP=op), 'syntax c warm')
            self.assertEqual(figures['instructions'], 60)
        batch.figures('romacs', 'syntax', dict(mode, PERFBENCH_OP='font-lock-ensure'), 'syntax c plain')
        self.assertEqual(made.count(('romacs', True)), 6)  # three per setup, not per row
        self.assertEqual(made.count(('romacs', False)), 1 + 3 * 3)  # one first use for the mode


class Table(unittest.TestCase):
    def test_the_saved_table_keeps_the_members_apart_and_says_how_romacs_ran(self):
        rows = [pb.row('startup -Q --batch', 'batch', 'run', {'wall': .05}, {'wall': .1}, 3),
                member_row('fibn', {'wall': 2.0}, {'wall': 1.0}, {'wall': 1.0})]
        made = results(rows)
        made['meta'].update(romacs='r', romacs_sha256='0' * 64, runtime='t', gnu='g', quick=False, load_start=1.0,
                            load_end=1.0, previous=None, romacs_lisp='compiled store')
        text = pb.table(made)
        self.assertLess(text.index('startup -Q'), text.index('GNU ELPA elisp-benchmarks'))
        self.assertLess(text.index('GNU ELPA elisp-benchmarks'), text.index('| elb fibn'))
        self.assertIn('Romacs compiled store.', text)


class Store(unittest.TestCase):
    def test_a_load_no_artifact_ran_is_named(self):
        samples = [{'loaded': ['/r/lisp/org.el', '/r/lisp/ox.el'], 'compiled': {'/r/lisp/org.el'}, 'published': 0},
                   {'loaded': ['/r/lisp/org.el', '/r/lisp/ox.el'],
                    'compiled': {'/r/lisp/org.el', '/r/lisp/ox.el'}, 'published': 0}]
        self.assertEqual(pb.store_note(samples), 'Romacs: compiled store, 1 of 2 loads compiled, read as source: ox.el')

    def test_every_load_compiled_and_no_load_at_all_say_so(self):
        self.assertEqual(pb.store_note([{'loaded': ['/r/a.el'], 'compiled': {'/r/a.el'}, 'published': 0}]),
                         'Romacs: compiled store, 1 of 1 loads compiled')
        self.assertEqual(pb.store_note([{'loaded': None, 'compiled': set(), 'published': 0}]),
                         'Romacs: compiled store, 0 of 0 loads compiled')

    def test_a_compile_during_a_row_is_said(self):
        note = pb.store_note([{'loaded': ['/r/a.el'], 'compiled': {'/r/a.el'}, 'published': 2}])
        self.assertIn('2 artifacts compiled during this row', note)

    def test_a_long_list_of_source_reads_is_cut_with_its_count(self):
        note = pb.store_note([{'loaded': [f'/r/{n}.el' for n in range(9)], 'compiled': set(), 'published': 0}])
        self.assertIn('and 3 more', note)

    def test_the_harness_own_lisp_is_no_load(self):
        loaded = [str(pb.HARNESS / 'parity-probe.el'), '/h/.config/romacs/init.el', '/r/a.el']
        self.assertEqual(pb.compiled_loads([{'loaded': loaded, 'compiled': {'/r/a.el'}, 'published': 0}]),
                         ({'/r/a.el'}, set()))

    def test_the_use_log_counts_from_its_mark(self):
        with tempfile.TemporaryDirectory() as directory:
            store = Path(directory)
            (store / 'gen').mkdir()
            log = store / 'gen/use.log'
            log.write_text('a/1\t/r/old.el\n')
            marks = pb.store_marks(store)
            with log.open('a') as out:
                out.write('a/2\t/r/new.el\n')
            (store / 'gen/key').mkdir()
            (store / 'gen/key/x.rlc').write_text('')
            self.assertEqual(pb.store_since(store, marks), {'compiled': {'/r/new.el'}, 'published': 1})
            log.write_text('a/3\t/r/x.el\n')  # compacted, shorter than its mark: no proof, and a compile ran
            self.assertEqual(pb.store_since(store, {'logs': {log: 10 ** 6}, 'at': time.time_ns() + 10 ** 12}),
                             {'compiled': set(), 'published': 1})

    def test_a_compile_the_store_then_pruned_still_counts(self):
        with tempfile.TemporaryDirectory() as directory:
            store = Path(directory)
            (store / 'gen/old').mkdir(parents=True)
            (store / 'gen/old/a.rlc').write_text('')
            os.utime(store / 'gen/old/a.rlc', ns=(1, 1))
            (store / 'gen/use.log').write_text('')
            marks = pb.store_marks(store)
            (store / 'gen/old/a.rlc').unlink()  # one removed
            (store / 'gen/new').mkdir()
            (store / 'gen/new/b.rlc').write_text('')  # one published: no net growth
            self.assertEqual(pb.store_since(store, marks)['published'], 1)

    def test_a_run_with_no_load_report_is_said_not_counted_as_none(self):
        note = pb.store_note([{'loaded': [], 'compiled': set(), 'published': 0, 'unreported': True},
                              {'loaded': ['/r/a.el'], 'compiled': {'/r/a.el'}, 'published': 0}])
        self.assertIn('loads not checked in 1 of 2 runs', note)


class Readme(unittest.TestCase):
    ROWS = staticmethod(lambda: [pb.row('startup -Q --batch', 'batch', 'run', {'wall': .05}, {'wall': .1}, 3),
                                 member_row('fibn', {'wall': 2.0}, {'wall': 1.0}, {'wall': 1.0})])

    def test_the_editor_table_has_no_elb_rows_and_the_elb_table_only_them(self):
        made = results(self.ROWS())
        self.assertNotIn('fibn', readme.section(made))
        elb = readme.elb_section(made)
        self.assertNotIn('startup', elb)
        self.assertIn("GNU's own benchmark suite", elb)
        self.assertIn('| fibn | 2 s | 1 s | 1 s | 0.50x | 1.00x |', elb)

    def test_the_header_says_how_romacs_ran(self):
        made = results(self.ROWS())
        self.assertIn('from source', readme.section(made))
        self.assertIn('not how an installation runs', readme.elb_section(made))
        made['meta']['install'] = {'files': 100, 'not_compiled': 3}
        for text in (readme.section(made), readme.elb_section(made)):
            self.assertIn('97 of the 100 files', text)
            self.assertIn('--compile-lisp-tree', text)
            self.assertNotIn('not how an installation runs', text)

    def test_without_native_compilation_the_column_is_absent_and_said_so(self):
        elb = readme.elb_section(results(self.ROWS(), native=False))
        self.assertNotIn('GNU native |', elb)
        self.assertIn('built without it', elb)

    def test_notes_carry_no_directories_and_no_empty_separator(self):
        self.assertEqual(readme.public('refused: timed out after 900s: -Q --batch -l /home/someone/tree/perfbench.el'),
                         'refused: timed out after 900s: -Q --batch -l perfbench.el')
        self.assertEqual(readme.public('wall refused: load 9.0 > 8.0; '), 'wall refused: load 9.0 > 8.0')
        self.assertEqual(readme.public('GNU 927/929 expected, Romacs 890/929 expected'),
                         'GNU 927/929 expected, Romacs 890/929 expected')

    def test_a_headline_needs_every_metric_measured_to_clear_the_margin(self):
        made = results([member_row('win', {'instructions': 100, 'wall': 1.0}, {'instructions': 10, 'wall': .1},
                                   {'instructions': 50, 'wall': .5}),
                        member_row('split', {'instructions': 100, 'wall': 1.0}, {'instructions': 100, 'wall': 1.0},
                                   {'instructions': 50, 'wall': 1.5}),
                        member_row('close', {'instructions': 100, 'wall': 1.0}, {'instructions': 100, 'wall': 1.0},
                                   {'instructions': 90, 'wall': .9}),
                        member_row('no-wall', {'instructions': 100}, {'instructions': 100}, {'instructions': 50})])
        found = {(m['row'], name) for m, name, *_ in readme.wins(made)}
        self.assertEqual(found, {('elb win', 'GNU'), ('elb no-wall', 'GNU'), ('elb no-wall', 'GNU native')})

    def test_two_negative_counts_make_no_win_of_their_ratio(self):
        made = results([pb.row('key C-f', 'gui', 'key', {'instructions': -100, 'wall': 1.0},
                               {'instructions': -10, 'wall': .5}, 3)])
        self.assertEqual(list(readme.wins(made)), [])

    def test_a_negative_ratio_and_a_summary_are_no_wins(self):
        made = results([member_row('noise', {'instructions': 100}, {'instructions': 100}, {'instructions': -5}),
                        member_row('geometric mean', {'instructions': 100}, {'instructions': 100}, {'instructions': 5})])
        self.assertEqual(list(readme.wins(made)), [])

    def test_headlines_carry_build_and_rerun_command(self):
        rows = [pb.row('how-many xdisp.c', 'batch', 'run', {'instructions': 100}, {'instructions': 10}, 3),
                pb.row('key C-f', 'gui', 'key', {'instructions': 100}, {'instructions': 200}, 3)]
        rows[1]['neomacs'] = {'instructions': 1000}
        text = readme.headlines(results(rows))
        self.assertIn("--only 'how-many xdisp.c'", text)
        self.assertIn('`aaaaaaaa`', text)
        self.assertIn("--neomacs NEOMACS --only 'key C-f'", text)
        self.assertEqual(readme.kept_wins(f'<!-- perfbench-headlines-begin -->\n{text}\n<!-- perfbench-headlines-end -->\n'),
                         {('how-many xdisp.c', 'GNU'), ('key C-f', 'neomacs')})

    def test_a_lost_headline_is_said(self):
        with tempfile.TemporaryDirectory() as directory:
            path, data = Path(directory) / 'README.md', Path(directory) / 'results.json'
            path.write_text('<!-- perfbench-table-begin -->\n<!-- perfbench-table-end -->\n'
                            '<!-- perfbench-headlines-begin -->\n| old row | GNU | 0.10x | - | ~a~ | =x= |\n'
                            '<!-- perfbench-headlines-end -->\n<!-- perfbench-elb-begin -->\n<!-- perfbench-elb-end -->\n')
            data.write_text(json.dumps(results(self.ROWS())))
            with contextlib.redirect_stderr(io.StringIO()) as err:
                readme.main([str(data), str(path)])
        self.assertIn('no longer a headline: old row against GNU', err.getvalue())

    def test_neomacs_has_its_columns_only_when_it_ran(self):
        rows = self.ROWS()
        self.assertNotIn('neomacs', readme.section(results(rows)))
        rows[0]['neomacs'] = {'wall': .2}
        made = results(rows)
        made['meta']['neomacs'] = {'version': 'Neomacs 1.2', 'commit': 'c' * 40}
        text = readme.section(made)
        self.assertIn('| neomacs time | Romacs/neomacs (instructions) |', text)
        self.assertIn('`cccccccc`', text)
        self.assertIn('| 0.50x |', text)

    def test_a_block_the_run_did_not_measure_is_kept(self):
        with tempfile.TemporaryDirectory() as directory:
            path, data = Path(directory) / 'README.md', Path(directory) / 'results.json'
            path.write_text('<!-- perfbench-table-begin -->\nOLD EDITOR\n<!-- perfbench-table-end -->\n'
                            '<!-- perfbench-elb-begin -->\nOLD ELB\n<!-- perfbench-elb-end -->\n')
            data.write_text(json.dumps(results([member_row('fibn', {'wall': 2.0}, {'wall': 1.0}, {'wall': 1.0})])))
            readme.main([str(data), str(path)])
            text = path.read_text()
        self.assertIn('OLD EDITOR', text)
        self.assertNotIn('OLD ELB', text)
        self.assertIn('| fibn |', text)


class Campaigns(unittest.TestCase):
    def test_quick_flag_defaults_runs_to_one_and_selects_quick_area(self):
        args = pb.parse_args(['--quick'])
        self.assertTrue(args.quick)
        self.assertEqual(args.runs, 1)
        self.assertEqual(args.only, ['quick'])
        chosen, every = pb.selection(args.only, pb.catalogue())
        self.assertFalse(every)
        self.assertEqual(set(chosen), set(pb.QUICK_ROWS))
        self.assertGreaterEqual(len(chosen), 10)
        self.assertLessEqual(len(chosen), 12)

    def test_quick_respects_explicit_runs_and_explicit_only(self):
        args = pb.parse_args(['--quick', '--runs', '4', '--only', 'mail'])
        self.assertEqual(args.runs, 4)
        self.assertEqual(args.only, ['mail'])
        default_args = pb.parse_args([])
        self.assertEqual(default_args.runs, 3)
        self.assertFalse(default_args.quick)

    def test_elisp_area_selects_all_lisp_and_every_elb_member(self):
        chosen, every = pb.selection(['elisp'], pb.catalogue())
        self.assertTrue(every)
        for name, _ in pb.MICRO + pb.UNCOMPILED:
            self.assertIn(name, chosen)
        for member in pb.ELB_DEFAULT:
            self.assertIn(f'elb {member}', chosen)
        self.assertNotIn('startup -Q --batch', chosen)

    def test_list_displays_all_campaign_and_opt_in_areas(self):
        listing = pb.format_list()
        for area in ('quick', 'elisp', 'mail', 'headline', 'elb'):
            self.assertIn(area, listing)


class Mail(unittest.TestCase):
    def test_mail_area_selection_and_plan_wiring(self):
        chosen, every = pb.selection(['mail'], pb.catalogue())
        self.assertFalse(every)
        self.assertEqual(chosen, [name for name, _ in pb.MAIL_ROWS])
        steps = pb.plan(None, set(chosen), False)
        self.assertEqual(len(steps), 1)
        self.assertEqual(steps[0][0], chosen)

    def test_missing_binary_skips_cleanly_with_note(self):
        ctx = mock.Mock(engines={'romacs': '/nonexistent/romacs-vm-gui'},
                        args=mock.Mock(romacs_mail=None, quick=True),
                        skipped=[])
        with mock.patch.object(pb.mail, 'discover_binaries', return_value=(None, '/usr/bin/romacs-mail')), \
             contextlib.redirect_stdout(io.StringIO()):
            rows = pb.mail_rows(ctx, {'mail cold index'})
        self.assertEqual(rows, [])
        self.assertEqual(len(ctx.skipped), 1)
        self.assertIn('notmuch', ctx.skipped[0])

    def test_mail_table_and_synthetic_maildir_formatting(self):
        with tempfile.TemporaryDirectory() as directory:
            mdir = Path(directory) / 'maildir'
            pb.write_maildir_batch(mdir, 20, 4)
            files = sorted((mdir / 'INBOX/cur').iterdir())
            self.assertEqual(len(files), 20)
            self.assertIn(pb.RARE_TOKEN, files[0].read_text())
            self.assertIn(pb.COMMON_TOKEN, files[0].read_text())
            self.assertIn('In-Reply-To:', files[1].read_text())
        made_rows = [pb.row('mail cold index', 'mail', 'run',
                            {'instructions': 2000, 'wall': 2.0, 'db_bytes': 2 * 1024 * 1024},
                            {'instructions': 1000, 'wall': 0.5, 'db_bytes': 1 * 1024 * 1024},
                            1, '1000 msgs / 200 threads; DB size notmuch 2.00 MiB, romacs-mail 1.00 MiB')]
        made = results(made_rows)
        made['meta'].update(romacs='r', romacs_sha256='0' * 64, runtime='t', gnu='g',
                            load_start=1.0, load_end=1.0, previous=None, romacs_lisp='compiled store')
        text = pb.table(made)
        self.assertIn('Mail: romacs-mail vs notmuch', text)
        self.assertIn('| mail cold index | run |', text)
        self.assertIn('0.25x', text)

    def test_verify_index_parity_passes_and_rejects_mismatches(self):
        rm_ok = 'indexed 1000/1000\n{"messages": 1000, "threads": 200}\n'
        self.assertEqual(pb.verify_index_parity('cold', 1000, 200, rm_ok, 1000, 200), '1000/200')
        with self.assertRaisesRegex(pb.Refused, 'index count mismatch'):
            pb.verify_index_parity('cold', 999, 200, rm_ok, 1000, 200)
        with self.assertRaisesRegex(pb.Refused, 'index count mismatch'):
            pb.verify_index_parity('cold', 1000, 200, '{"messages": 1000, "threads": 199}', 1000, 200)
        with self.assertRaisesRegex(pb.Refused, 'no JSON summary'):
            pb.verify_index_parity('cold', 1000, 200, 'not json', 1000, 200)

    def test_verify_search_parity_checks_counts_and_normalized_subjects(self):
        nm_ok = json.dumps([{'subject': 'Re: Perfbench topic 1', 'total': 5},
                            {'subject': 'Perfbench topic 2', 'total': 1}])
        rm_ok = json.dumps([{'subject': 'Perfbench topic 1', 'total': 5},
                            {'subject': 'Perfbench topic 2', 'total': 1}])
        self.assertEqual(pb.verify_search_parity('search', nm_ok, rm_ok, 2), '2 threads')
        with self.assertRaisesRegex(pb.Refused, 'row count mismatch'):
            pb.verify_search_parity('search', '[]', rm_ok, 2)
        rm_diff = json.dumps([{'subject': 'Different topic', 'total': 5},
                              {'subject': 'Perfbench topic 2', 'total': 1}])
        with self.assertRaisesRegex(pb.Refused, 'differ'):
            pb.verify_search_parity('search', nm_ok, rm_diff, 2)
        rm_wrong_total = json.dumps([{'subject': 'Perfbench topic 1', 'total': 4},
                                     {'subject': 'Perfbench topic 2', 'total': 1}])
        with self.assertRaisesRegex(pb.Refused, 'differ'):
            pb.verify_search_parity('search', nm_ok, rm_wrong_total, 2)

    def test_verify_show_parity_checks_count_message_ids_bodies_and_token(self):
        def make_pair(count=5, rm_id0='msg-0@bench', body0=f'hello {pb.RARE_TOKEN}', rm_body1=None):
            nm_msgs = [
                {'id': f'msg-{i}@bench', 'headers': {'Subject': 'S'},
                 'body': [{'content': body0 if i == 0 else f'body {i}'}]}
                for i in range(count)
            ]
            nm_out = json.dumps([[[[m, []] for m in nm_msgs]]])
            rm_out = json.dumps({'messages': [
                {'message_id': rm_id0 if i == 0 else f'msg-{i}@bench',
                 'body': body0 if i == 0 else (rm_body1 if i == 1 and rm_body1 is not None else f'body {i}')}
                for i in range(count)
            ]})
            return nm_out, rm_out

        nm_ok, rm_ok = make_pair()
        self.assertEqual(pb.verify_show_parity(nm_ok, rm_ok, 5, pb.RARE_TOKEN), '5 msgs')
        with self.assertRaisesRegex(pb.Refused, 'message count mismatch'):
            pb.verify_show_parity(*make_pair(count=4), 5, pb.RARE_TOKEN)
        with self.assertRaisesRegex(pb.Refused, 'Message-ID mismatch'):
            pb.verify_show_parity(*make_pair(rm_id0='wrong@bench'), 5, pb.RARE_TOKEN)
        with self.assertRaisesRegex(pb.Refused, 'empty message body'):
            pb.verify_show_parity(*make_pair(body0='   '), 5, pb.RARE_TOKEN)
        with self.assertRaisesRegex(pb.Refused, 'body mismatch for msg-1@bench'):
            pb.verify_show_parity(*make_pair(rm_body1='corrupted body 1'), 5, pb.RARE_TOKEN)
        with self.assertRaisesRegex(pb.Refused, pb.RARE_TOKEN):
            pb.verify_show_parity(*make_pair(body0='plain text without token'), 5, pb.RARE_TOKEN)

    def test_verify_tag_parity_checks_mutation_and_restore(self):
        self.assertEqual(pb.verify_tag_parity('tag', 300, 0, 299, 1, 300, 0), 'inbox 300->299->300')
        with self.assertRaisesRegex(pb.Refused, 'tag mutation did not apply'):
            pb.verify_tag_parity('tag', 300, 0, 300, 0, 300, 0)
        with self.assertRaisesRegex(pb.Refused, 'tag restore did not apply'):
            pb.verify_tag_parity('tag', 300, 0, 299, 1, 299, 1)


class Baseline(unittest.TestCase):
    def test_baseline_loads_from_file_or_run_directory_and_formats_campaign_summary(self):
        with tempfile.TemporaryDirectory() as directory:
            run_dir = Path(directory) / 'base-run'
            run_dir.mkdir()
            base_rows = [
                pb.row('micro named call', 'micro', 'iteration', {'instructions': 100, 'wall': 1.0},
                       {'instructions': 200, 'wall': 2.0}, 1),
                pb.row('prim gethash', 'micro', 'iteration', {'instructions': 100, 'wall': 1.0},
                       {'instructions': 100, 'wall': 1.0}, 1),
                pb.row('startup -Q --batch', 'batch', 'run', {'instructions': 100, 'wall': 1.0},
                       {'instructions': 100, 'wall': 1.0}, 1),
            ]
            base_data = {'meta': {'commit': '111111111111', 'started': '20261201T000000Z',
                                  'romacs_lisp': 'compiled store'}, 'rows': base_rows}
            base_file = run_dir / 'results.json'
            base_file.write_text(json.dumps(base_data))

            loaded_dir, path_dir = pb.load_baseline(run_dir)
            loaded_file, path_file = pb.load_baseline(base_file)
            self.assertEqual(path_dir, base_file)
            self.assertEqual(path_file, base_file)
            self.assertEqual(loaded_dir['meta']['commit'], '111111111111')

            after_rows = [
                pb.row('micro named call', 'micro', 'iteration', {'instructions': 100, 'wall': 1.0},
                       {'instructions': 150, 'wall': 1.5}, 1),
                pb.row('prim gethash', 'micro', 'iteration', {'instructions': 100, 'wall': 1.0},
                       {'instructions': 110, 'wall': 1.1}, 1),
                pb.row('startup -Q --batch', 'batch', 'run', {'instructions': 100, 'wall': 1.0},
                       {'instructions': 101, 'wall': 1.01}, 1),
            ]
            made = {
                'meta': {'commit': '222222222222', 'started': '20261206T000000Z', 'romacs': 'r',
                         'romacs_sha256': '0' * 64, 'runtime': 't', 'gnu': 'g', 'runs': 1,
                         'max_load': 8.0, 'load_start': 1.0, 'load_end': 1.0,
                         'previous': '20261201T000000Z', 'baseline': str(base_file),
                         'baseline_label': '111111111111 20261201T000000Z', 'romacs_lisp': 'compiled store'},
                'skipped': [],
                'rows': pb.with_ratios(after_rows, [loaded_file]),
            }
            text = pb.table(made)
            self.assertIn('## Campaign delta summary (vs 111111111111 20261201T000000Z)', text)
            self.assertIn('1 improved, 1 regressed, 1 unchanged', text)
            self.assertIn('Improved: `micro named call`', text)
            self.assertIn('Regressed: `prim gethash`', text)
            self.assertIn('Unchanged (1): `startup -Q --batch`', text)

    def test_baseline_and_previous_together_are_rejected(self):
        with self.assertRaises(SystemExit):
            pb.parse_args(['--baseline', 'a.json', '--previous', 'b.json'])


class FailFastPrompt(unittest.TestCase):
    def test_session_error_record_raises_refused_immediately(self):
        with self.assertRaisesRegex(pb.Refused, 'open-xdisp-ts: unexpected minibuffer prompt: Apply local'):
            pb.parse_session_result('open-xdisp-ts', '(:error "unexpected minibuffer prompt: Apply local")\n')
        self.assertEqual(pb.parse_session_result('ok', '(0.5 0.01 nil nil 0)\n'), [0.5, 0.01, None, None, 0])

    def test_active_minibuffer_fails_fast_with_prompt_text(self):
        session = mock.Mock()
        session.ask.return_value = 'Apply local variables? (y or n)'
        with self.assertRaisesRegex(pb.Refused, 'Apply local variables'):
            pb.check_minibuffer_free(session, 'code_keys xdisp.c')
        session.ask.return_value = None
        pb.check_minibuffer_free(session, 'code_keys xdisp.c')


class ReuseRuntime(unittest.TestCase):
    def _make_verified_install(self, root, *, with_build_json=True, sha_override=None, el_mtime=1000.0, rlc_mtime=2000.0):
        prefix = root / 'build'
        current = installation(prefix)
        binary = current.resolve()
        lisp_dir = prefix / 'share/romacs/lisp'
        os.utime(lisp_dir / 'bundled.json', (el_mtime, el_mtime))
        store = binary.with_name(f'{binary.name}.lisp')
        ids_dir = store / 'ids'
        ids_dir.mkdir(parents=True)
        sources = {'subr.el': "(provide 'subr)\n", 'extra.el': "(provide 'extra)\n"}
        rlcs = {}
        total_bytes = 0
        for idx, (rel, body) in enumerate(sources.items()):
            path = lisp_dir / rel
            path.write_text(body)
            os.utime(path, (el_mtime, el_mtime))
            st = path.stat()
            id_name = (f'{st.st_dev}-{st.st_ino}-{st.st_size}-'
                       f'{st.st_mtime_ns // 10**9}.{st.st_mtime_ns % 10**9:09d}-'
                       f'{st.st_ctime_ns // 10**9}.{st.st_ctime_ns % 10**9:09d}')
            (ids_dir / id_name).write_text(hashlib.sha256(path.read_bytes()).hexdigest())
            key_dir = store / '0123456789abcdef' / f'key{idx}'
            key_dir.mkdir(parents=True)
            rlc = key_dir / f'{rel}.rlc'
            payload = b'\x00/lisp/' + rel.encode() + b'\x00' + (b'P' * 640)
            checksum = pb.rlc_checksum(payload)
            assert checksum is not None, 'libxxhash required for RLC7 fixture'
            rlc.write_bytes(b'RLC7\n' + checksum + payload)
            os.utime(rlc, (rlc_mtime, rlc_mtime))
            total_bytes += rlc.stat().st_size
            rlcs[rel] = rlc
        if with_build_json:
            sha = sha_override if sha_override is not None else hashlib.sha256(binary.read_bytes()).hexdigest()
            (prefix / 'build.json').write_text(json.dumps({'commit': 'c' * 40, 'binary_sha256': sha}))
        else:
            (prefix / 'build.json').unlink(missing_ok=True)
        (prefix / 'compile-lisp.log').write_text(json.dumps({
            'files': len(sources), 'compiled': len(sources), 'compiled_before': 0,
            'source_only': [], 'errors': [], 'failed': [],
            'artifact_bytes': total_bytes, 'store_bytes': total_bytes, 'store': str(store),
        }) + '\n')
        return prefix, binary, store, lisp_dir / 'subr.el', rlcs

    def test_reuse_runtime_uses_matching_compiled_store_without_staging(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            prefix, binary, store, _, _ = self._make_verified_install(root)
            cache = root / 'cache'
            cache.mkdir()
            with mock.patch.object(pb.staging, 'stage_install', side_effect=AssertionError('must not stage')), \
                 contextlib.redirect_stdout(io.StringIO()):
                got_bin, got_rt, got_store, meta = pb.resolve_romacs_runtime(
                    cache, binary, prefix / 'share/romacs', reuse_runtime=True)
            self.assertEqual(got_bin, binary)
            self.assertEqual(got_store, store)
            self.assertEqual(got_rt, (prefix / 'share/romacs').resolve())
            self.assertTrue(meta['reused'])
            self.assertEqual(meta['files'], 2)

    def test_reuse_runtime_refuses_missing_build_metadata_and_stages_anew(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            prefix, binary, _, _, _ = self._make_verified_install(root, with_build_json=False)
            reused, reason = pb.verify_reusable_runtime(binary, prefix / 'share/romacs')
            self.assertIsNone(reused)
            self.assertIn('build.json', reason)
            cache = root / 'cache'
            cache.mkdir()
            staged_bin = root / 'staged/romacs-vm-gui'
            with mock.patch.object(pb.staging, 'stage_install', return_value=(staged_bin, {'files': 2})) as stage, \
                 contextlib.redirect_stderr(io.StringIO()) as err:
                got_bin, *_ = pb.resolve_romacs_runtime(cache, binary, prefix / 'share/romacs', reuse_runtime=True)
            stage.assert_called_once()
            self.assertEqual(got_bin, staged_bin)
            self.assertIn('staging anew', err.getvalue())

    def test_reuse_runtime_falls_back_to_staging_on_sha_mismatch(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            prefix, binary, _, _, _ = self._make_verified_install(root, sha_override='0' * 64)
            reused, reason = pb.verify_reusable_runtime(binary, prefix / 'share/romacs')
            self.assertIsNone(reused)
            self.assertIn('sha256', reason)
            self.assertIsNone(pb.try_reuse_runtime(binary, prefix / 'share/romacs'))

    def test_reuse_runtime_refuses_newer_el_source_in_runtime_lisp(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            prefix, binary, _, lisp_file, _ = self._make_verified_install(root, el_mtime=1000.0, rlc_mtime=2000.0)
            os.utime(lisp_file, (3000.0, 3000.0))
            reused, reason = pb.verify_reusable_runtime(binary, prefix / 'share/romacs')
            self.assertIsNone(reused)
            self.assertIn('subr.el is newer than compiled store', reason)
            cache = root / 'cache'
            cache.mkdir()
            staged_bin = root / 'staged/romacs-vm-gui'
            with mock.patch.object(pb.staging, 'stage_install', return_value=(staged_bin, {'files': 2})) as stage, \
                 contextlib.redirect_stderr(io.StringIO()):
                got_bin, *_ = pb.resolve_romacs_runtime(cache, binary, prefix / 'share/romacs', reuse_runtime=True)
            stage.assert_called_once()
            self.assertEqual(got_bin, staged_bin)

    def test_reuse_runtime_refuses_partial_store_when_rlc_deleted(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            prefix, binary, _, _, rlcs = self._make_verified_install(root)
            rlcs['extra.el'].unlink()
            reused, reason = pb.verify_reusable_runtime(binary, prefix / 'share/romacs')
            self.assertIsNone(reused)
            self.assertIn('.rlc', reason)
            cache = root / 'cache'
            cache.mkdir()
            staged_bin = root / 'staged/romacs-vm-gui'
            with mock.patch.object(pb.staging, 'stage_install', return_value=(staged_bin, {'files': 2})) as stage, \
                 contextlib.redirect_stderr(io.StringIO()):
                got_bin, *_ = pb.resolve_romacs_runtime(cache, binary, prefix / 'share/romacs', reuse_runtime=True)
            stage.assert_called_once()
            self.assertEqual(got_bin, staged_bin)

    def test_reuse_runtime_refuses_modified_el_content_even_with_same_mtime(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            prefix, binary, _, lisp_file, _ = self._make_verified_install(root, el_mtime=1000.0, rlc_mtime=2000.0)
            # Same byte length and restored mtime, different content.
            lisp_file.write_text("(provide 'SUBR)\n")
            os.utime(lisp_file, (1000.0, 1000.0))
            reused, reason = pb.verify_reusable_runtime(binary, prefix / 'share/romacs')
            self.assertIsNone(reused)
            self.assertIn('subr.el', reason)
            cache = root / 'cache'
            cache.mkdir()
            staged_bin = root / 'staged/romacs-vm-gui'
            with mock.patch.object(pb.staging, 'stage_install', return_value=(staged_bin, {'files': 2})) as stage, \
                 contextlib.redirect_stderr(io.StringIO()):
                got_bin, *_ = pb.resolve_romacs_runtime(cache, binary, prefix / 'share/romacs', reuse_runtime=True)
            stage.assert_called_once()
            self.assertEqual(got_bin, staged_bin)

    def test_reuse_runtime_refuses_corrupt_rlc_payload_past_byte_512(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            prefix, binary, _, _, rlcs = self._make_verified_install(root, el_mtime=1000.0, rlc_mtime=2000.0)
            target = rlcs['subr.el']
            raw = bytearray(target.read_bytes())
            self.assertGreater(len(raw), 600)
            raw[600] ^= 0x01  # same size, same mtime, corrupted past byte 512
            target.write_bytes(bytes(raw))
            os.utime(target, (2000.0, 2000.0))
            reused, reason = pb.verify_reusable_runtime(binary, prefix / 'share/romacs')
            self.assertIsNone(reused)
            self.assertIn('corrupt artifact checksum', reason)
            cache = root / 'cache'
            cache.mkdir()
            staged_bin = root / 'staged/romacs-vm-gui'
            with mock.patch.object(pb.staging, 'stage_install', return_value=(staged_bin, {'files': 2})) as stage, \
                 contextlib.redirect_stderr(io.StringIO()):
                got_bin, *_ = pb.resolve_romacs_runtime(cache, binary, prefix / 'share/romacs', reuse_runtime=True)
            stage.assert_called_once()
            self.assertEqual(got_bin, staged_bin)

    def test_prepare_batch_world_recognizes_prebuilt_worlds_beside_binary(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            binary = root / 'romacs-vm-gui'
            binary.write_text('')
            worlds = root / 'romacs-vm-gui.worlds'
            worlds.mkdir()
            (worlds / 'batch.rwi').write_bytes(b'world')
            ctx = mock.Mock(engines={'romacs': str(binary)})
            with mock.patch.object(pb.staging, 'boot_instructions', return_value=10_000_000), \
                 mock.patch.object(pb.staging, 'wait_for_world', side_effect=AssertionError('must not wait')):
                ceiling = pb.prepare_batch_world(ctx, {'XDG_CACHE_HOME': str(root / 'cache')})
            self.assertEqual(ceiling, 20_000_000)


if __name__ == '__main__':
    unittest.main()
