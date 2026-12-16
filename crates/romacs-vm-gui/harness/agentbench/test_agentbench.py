"""agentbench's pure parts: grading, transcripts, tables, the fixture server.

    python3 -B -m unittest crates/romacs-vm-gui/harness/agentbench/test_agentbench.py
"""
import json
import os
import signal
from pathlib import Path
import sys
import unittest
import urllib.parse
import urllib.request

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

from fixture_server import FixtureServer  # noqa: E402
import readme  # noqa: E402
import report  # noqa: E402
import scoring  # noqa: E402
import session as session_lib  # noqa: E402
import tasks_lib  # noqa: E402
import transcript  # noqa: E402


def task(assertions, start='fixture:a.html', answer=None):
    return {'id': 't', 'prompt': 'Do it at fixture:b.html.', 'start': start, 'answer': answer or {},
            'check': {'all': assertions}}


class Grading(unittest.TestCase):
    def test_kinds(self):
        answer = {'v': '1.2.3', 'n': 42, 'xs': ['b', 'a'], 'deep': {'t': 'Ada'}, 'flag': True}
        cases = [({'kind': 'exact', 'field': 'deep.t', 'expected': 'Ada'}, True),
                 ({'kind': 'exact', 'field': 'deep.t', 'expected': 'ada'}, False),
                 ({'kind': 'exact', 'field': 'deep.t', 'expected': 'ada', 'case_insensitive': True}, True),
                 ({'kind': 'exact', 'field': 'n', 'expected': '42'}, False),
                 ({'kind': 'exact', 'field': 'flag', 'expected': 1}, False),
                 ({'kind': 'regex', 'field': 'v', 'pattern': '^\\d+\\.\\d+\\.\\d+$'}, True),
                 ({'kind': 'regex', 'field': 'deep.t', 'pattern': '^ADA$', 'flags': 'i'}, True),
                 ({'kind': 'range', 'field': 'n', 'min': 40, 'max': 41}, False),
                 ({'kind': 'range', 'field': 'n', 'min': 42, 'max': 42}, True),
                 ({'kind': 'set', 'field': 'xs', 'expected': ['a', 'b']}, True),
                 ({'kind': 'set', 'field': 'xs', 'expected': ['a']}, False),
                 ({'kind': 'exact', 'field': 'missing', 'expected': 1}, False)]
        for check, want in cases:
            self.assertEqual(tasks_lib.grade(task([check]), answer, [])[0], want, check)

    def test_all_must_pass(self):
        checks = [{'kind': 'exact', 'field': 'a', 'expected': 1}, {'kind': 'exact', 'field': 'b', 'expected': 2}]
        self.assertFalse(tasks_lib.grade(task(checks), {'a': 1, 'b': 3}, [])[0])
        self.assertTrue(tasks_lib.grade(task(checks), {'a': 1, 'b': 2}, [])[0])
        self.assertEqual(tasks_lib.grade(task(checks), None, []), (False, 'no answer'))

    def test_schema(self):
        schema = {'type': 'object', 'properties': {'n': {'type': 'integer'}, 'xs': {'type': 'array', 'items': {'type': 'string'}}},
                  'required': ['n'], 'additionalProperties': False}
        self.assertTrue(tasks_lib.grade(task([], answer=schema), {'n': 1, 'xs': ['a']}, [])[0])
        for bad in ({'n': 1.5}, {'n': True}, {}, {'n': 1, 'other': 2}, {'n': 1, 'xs': [3]}):
            self.assertFalse(tasks_lib.grade(task([], answer=schema), bad, [])[0], bad)

    def test_log(self):
        events = [{'event': 'dialog', 'step': 'a', 'accepted': False}, {'event': 'other'},
                  {'event': 'dialog', 'step': 'b', 'value': {'x': 1, 'y': 2}}]
        def log(how, want):
            return tasks_lib.grade(task([{'kind': 'log', 'filter': {'event': 'dialog'}, 'assert': {how: want}}]), {}, events)[0]
        self.assertTrue(log('sequence', [{'step': 'a'}, {'step': 'b', 'value': {'x': 1}}]))
        self.assertFalse(log('sequence', [{'step': 'a'}]))  # exact length
        self.assertFalse(log('sequence', [{'step': 'b'}, {'step': 'a'}]))
        self.assertTrue(log('contains', {'accepted': False}))
        self.assertFalse(log('contains', {'accepted': 0}))
        self.assertTrue(log('none', {'step': 'c'}))
        self.assertFalse(log('none', {'step': 'a'}))
        self.assertTrue(log('field_equals', {'index': -1, 'field': 'value.y', 'expected': 2}))
        self.assertFalse(log('field_equals', {'index': 5, 'field': 'step', 'expected': 'a'}))
        self.assertTrue(log('field_absent', {'index': -1, 'field': 'accepted'}))
        self.assertFalse(log('field_absent', {'index': 0, 'field': 'accepted'}))
        self.assertFalse(log('field_absent', {'index': 9, 'field': 'accepted'}))

    def test_strict_equality_all_the_way_down(self):
        self.assertFalse(tasks_lib.equal([1], [True]))
        self.assertFalse(tasks_lib.equal({'a': [1]}, {'a': [True]}))
        self.assertFalse(tasks_lib.equal([1, 2], [1]))
        self.assertTrue(tasks_lib.equal({'a': ['X']}, {'a': ['x']}, fold=True))

    def test_retry_judged_by_the_last_submission(self):
        form = next(t for t in tasks_lib.load(HERE / 'tasks') if t['id'] == 'form-all-inputs')
        good = {'contact_email': 'ops@helios.example', 'oncall_phone': '+1-555-0194', 'deploy_token': 'K9-mira-7741',
                'target_date': '2027-03-15', 'window_time': '02:30', 'notes': 'Zero-downtime rollout',
                'project_name': 'Helios Gateway', 'replicas': '4', 'region': 'eu-central', 'accent_color': '#2b6cb0',
                'tier': 'prod', 'notify_email': 'on', 'notify_pagerduty': 'on'}
        answer = {'project_name': 'Helios Gateway', 'replicas': 4, 'region': 'eu-central', 'accent_color': '#2B6CB0',
                  'tier': 'prod', 'enabled_flags': ['notify_email', 'notify_pagerduty']}
        mistake = {'event': 'echo', 'form': {**good, 'opt_marketing': 'on', 'region': 'us-east'}}
        self.assertTrue(tasks_lib.grade(form, answer, [mistake, {'event': 'echo', 'form': good}])[0])
        self.assertFalse(tasks_lib.grade(form, answer, [{'event': 'echo', 'form': good}, mistake])[0])
        self.assertFalse(tasks_lib.grade(form, answer, [{'event': 'echo', 'form': {**good, 'tier': 'canary'}}])[0])

    def test_unknown_kind_refused(self):
        for assertion in ({'kind': 'log', 'assert': {'fuzzy': 1}}, {'kind': 'fuzzy', 'field': 'a', 'expected': 1}):
            with self.assertRaises(ValueError):
                tasks_lib.grade(task([assertion]), {'a': 1}, [])

    def test_prompt_resolves_fixtures(self):
        text = tasks_lib.prompt(task([]), 'http://127.0.0.1:9')
        self.assertIn('Do it at http://127.0.0.1:9/b.html.', text)
        self.assertIn('Start at: http://127.0.0.1:9/a.html', text)
        self.assertIn('Start at: https://x.org/', tasks_lib.prompt(task([], 'https://x.org/'), 'b'))

    def test_held_out_set_loads(self):
        tasks = tasks_lib.load(HERE / 'tasks')
        self.assertEqual(len(tasks), 15)
        for t in tasks:
            if t['start'].startswith('fixture:'):
                self.assertTrue((HERE / 'tasks/fixtures' / t['start'][8:]).exists(), t['id'])


class Scoring(unittest.TestCase):
    def classify(self, start='fixture:a.html', problem=None, timed_out=False, **figures):
        base = {'ended': True, 'is_error': False, 'turns': 3, 'calls': 2, 'answer': {'a': 1}, 'result_text': ''}
        checks = task([{'kind': 'exact', 'field': 'a', 'expected': 1}], start)
        return scoring.classify(checks, {**base, **figures}, [], timed_out, 300, problem, 0)[0]

    def test_statuses(self):
        self.assertEqual(self.classify(), 'ok')
        self.assertEqual(self.classify(is_error=True), 'error')  # a right answer does not hide a crash
        self.assertEqual(self.classify(ended=False), 'error')
        self.assertEqual(self.classify(problem='offered more'), 'harness-error')
        self.assertEqual(self.classify(timed_out=True), 'timeout')
        self.assertEqual(self.classify(is_error=True, result_text='Claude AI usage limit reached'), 'harness-error')
        self.assertEqual(self.classify(is_error=True, result_text="Claude Code can't use your Claude subscription, "
                                       'usually because a payment is past due'), 'harness-error')
        self.assertEqual(self.classify(turns=None, calls=0, answer=None, ended=False), 'harness-error')
        self.assertEqual(self.classify(answer={'a': 2}), 'wrong')
        self.assertEqual(self.classify(answer=None), 'no-answer')
        self.assertEqual(self.classify(start='https://x.org/', calls=0), 'wrong')  # from memory
        self.assertEqual(self.classify(start='https://x.org/'), 'ok')


class Processes(unittest.TestCase):
    def test_end_group_reaches_escaped_processes(self):
        import subprocess
        import time
        marker = 'test-' + str(id(self))
        env = {'PATH': '/usr/bin:/bin', session_lib.arms_lib.MARKER: marker}
        # One child escapes the group (setsid), one escapes the marker too.
        process = subprocess.Popen(['bash', '-c', 'setsid sleep 60 & env -i setsid sleep 61 & sleep 60'], env=env,
                                   start_new_session=True)
        session_lib.GRACE, grace = 1, session_lib.GRACE
        watch = session_lib.Watch(marker, '/nonexistent', process.pid)
        try:
            deadline = time.time() + 5
            while len(watch.alive()) < 3 and time.time() < deadline:
                watch.scan()
                time.sleep(.1)
            self.assertEqual(len(watch.alive()), 3)
            self.assertEqual(session_lib.end_group(process, watch), [])
        finally:
            watch.stop()
            session_lib.GRACE = grace

    def test_reused_pids_are_not_the_session(self):
        import subprocess
        # An outsider, with a child, under a pid the session once had.
        outsider = subprocess.Popen(['bash', '-c', 'sleep 60 & wait'], start_new_session=True)
        harness = subprocess.Popen(['true'])
        harness.wait()
        watch = session_lib.Watch('test-reuse', '/nonexistent', harness.pid)
        try:
            watch.stop()
            watch.tree[outsider.pid] = 'another start time'
            watch.harness_pid, watch.harness_started = outsider.pid, 'another start time'
            watch.scan()
            self.assertEqual(watch.alive(), [])
            self.assertEqual(watch.seen, set())
        finally:
            # Stop the private group. The child also holds the runner's pipe open.
            os.killpg(outsider.pid, signal.SIGKILL)
            outsider.wait()

    def test_no_group_signal_after_the_leader_is_reaped(self):
        import subprocess
        from unittest import mock
        process = subprocess.Popen(['true'], start_new_session=True)
        process.wait()
        watch = session_lib.Watch('test-reaped', '/nonexistent', process.pid)
        watch.stop()
        with mock.patch.object(session_lib.os, 'killpg') as killpg:
            self.assertEqual(session_lib.end_group(process, watch), [])
        killpg.assert_not_called()


class Transcript(unittest.TestCase):
    def test_parse(self):
        lines = [json.dumps(e) for e in [
            {'type': 'system', 'subtype': 'init', 'tools': ['mcp__romacs__browser_open', 'StructuredOutput']},
            {'type': 'assistant', 'message': {'content': [
                {'type': 'tool_use', 'name': 'mcp__romacs__browser_open', 'input': {}},
                {'type': 'tool_use', 'name': 'mcp__romacs__browser_eval', 'input': {}}]}},
            {'type': 'assistant', 'message': {'content': [
                {'type': 'tool_use', 'name': 'StructuredOutput', 'input': {'title': 'Ada'}}]}},
            {'type': 'result', 'num_turns': 3, 'total_cost_usd': 0.01, 'duration_ms': 900,
             'usage': {'input_tokens': 5, 'cache_read_input_tokens': 100, 'cache_creation_input_tokens': 10,
                       'output_tokens': 7}}]] + ['not json']
        got = transcript.parse(lines)
        self.assertEqual((got['calls'], got['escape_calls'], got['turns'], got['in_tok'], got['out_tok']),
                         (2, 1, 3, 115, 7))
        self.assertEqual(got['answer'], {'title': 'Ada'})
        self.assertEqual(got['by_tool'], {'browser_open': 1, 'browser_eval': 1})

    def test_answer_from_text(self):
        result = {'type': 'result', 'result': 'done: {"a": 1} and then {"b": {"c": 2}}'}
        self.assertEqual(transcript.parse([json.dumps(result)])['answer'], {'b': {'c': 2}})
        self.assertIsNone(transcript.parse([])['answer'])

    def test_escapes(self):
        names = ['browser_eval', 'browser_cdp', 'browser_evaluate', 'browser_run_code_unsafe', 'evaluate_script',
                 'browser_click', 'take_snapshot']
        self.assertEqual(transcript.escapes(names), sorted(names[:5]))


def session(arm, task, status='ok', **figures):
    base = {'model': 'm', 'arm': arm, 'task': task, 'status': status, 'why': 'x', 'calls': 2, 'turns': 3,
            'wall': 10, 'load': 1, 'in_tok': 1000, 'out_tok': 100, 'cost': 0.1, 'escape_calls': 0}
    return {**base, **figures}


def whole(sessions, **meta):
    arms = {a: {'tool_count': 10, 'schema_bytes': 100} for a in ('romacs', 'playwright', 'chrome-devtools')}
    base = {'commit': 'c' * 40, 'tasks': ['a', 'b'], 'models': ['m'], 'runs': 3, 'max_load': 8, 'arms': arms,
            'arm_names': list(arms), 'task_set': 'held-out', 'finished': 'now', 'started': '2026-12-07'}
    return {'meta': {**base, **meta}, 'sessions': sessions}


class Tables(unittest.TestCase):
    def data(self):
        sessions = [session('romacs', 'a', calls=2), session('romacs', 'a', calls=4, escape_calls=2),
                    session('playwright', 'a', calls=5), session('playwright', 'a', 'wrong', calls=1),
                    session('romacs', 'b', 'timeout'), session('playwright', 'b', wall=99, load=20),
                    session('playwright', 'b', 'harness-error')]
        meta = {'commit': 'c' * 40, 'tasks': ['a', 'b'], 'models': ['m'], 'runs': 2, 'max_load': 8,
                'arms': {'romacs': {}, 'playwright': {}}}
        return {'meta': meta, 'sessions': sessions}

    def test_medians_over_successes(self):
        table = report.cells(self.data())
        self.assertEqual(table[('m', 'a', 'romacs')]['calls'], 3)
        self.assertEqual(table[('m', 'a', 'romacs')]['escape_calls'], 1)
        self.assertEqual(table[('m', 'a', 'playwright')]['calls'], 5)  # the wrong fast run left out
        self.assertEqual((table[('m', 'a', 'playwright')]['ok'], table[('m', 'a', 'playwright')]['n']), (1, 2))
        self.assertIsNone(table[('m', 'b', 'playwright')]['wall'])  # over max load
        self.assertEqual(table[('m', 'b', 'playwright')]['n'], 1)  # the harness error left out

    def test_wins_on_common_tasks(self):
        sums, common, counted = report.suite(self.data(), 'm')
        self.assertEqual(common, ['a'])
        self.assertEqual((sums['romacs']['calls'], sums['playwright']['calls']), (3, 5))
        self.assertEqual((sums['romacs']['escape_calls'], sums['playwright']['escape_calls']), (1, 0))
        self.assertIn('**3**', report.wins(self.data()))

    def test_sums_only_where_every_arm_has_the_figure(self):
        data = self.data()
        data['sessions'] += [session('romacs', 'b'), session('playwright', 'a', wall=None)]
        data['sessions'] = [s for s in data['sessions'] if not (s['arm'] == 'playwright' and s['task'] == 'a'
                                                              and s['status'] == 'ok' and s['wall'] == 10)]
        sums, common, counted = report.suite(data, 'm')
        self.assertEqual(common, ['a', 'b'])
        self.assertEqual(counted['wall'], [])  # a: Playwright's wall is None; b: over the load
        self.assertIsNone(sums['romacs']['wall'])
        self.assertIn('wall s (0 tasks)', report.wins(data))

    def test_full_lists_losses_and_failures(self):
        data = self.data()
        data['sessions'].append(session('romacs', 'b', 'error', why='line one\nline | two'))
        text = report.full(data)
        self.assertIn('* b: solved 0/2, Playwright MCP 1/1', text)
        self.assertIn('| None | m | a | Playwright MCP | wrong |', text)
        self.assertIn('| None | m | b | Romacs | timeout |', text)
        self.assertIn('| error | line one line / two |', text)


class Readme(unittest.TestCase):
    def test_refusals(self):
        clean = [session(a, t) for a in ('romacs', 'playwright', 'chrome-devtools') for t in 'ab']
        self.assertEqual(readme.refusals(whole(clean)), [])
        for meta, sessions, why in (({'only': 'a'}, clean, 'partial'), ({'runs': 1}, clean, 'fewer than 3'),
                                    ({'task_set': '/x'}, clean, 'held-out'), ({'tasks_dirty': True}, clean, 'task tree'),
                                    ({'aborted': 'load'}, clean, 'stopped'), ({'leaks': ['/tmp/x']}, clean, 'leaks'),
                                    ({'arm_names': ['romacs']}, clean, 'all three'),
                                    ({}, clean + [session('romacs', 'a', 'harness-error')], 'harness'),
                                    ({}, clean + [session('romacs', 'a', violations=['x'])], 'violations')):
            self.assertTrue(any(why in r for r in readme.refusals(whole(sessions, **meta))), why)

    def test_binary_from_another_commit(self):
        data = whole([session(a, 'a') for a in ('romacs', 'playwright', 'chrome-devtools')])
        data['meta']['arms']['romacs'] = {'binary_commit': 'b' * 40, 'lisp_commit': 'l' * 40}
        self.assertTrue(any('not the Lisp commit' in r for r in readme.refusals(data)))
        self.assertIn('**Mismatch: the Romacs binary is bbbbbbbbbbbb, its Lisp llllllllllll.**', report.header(data))

    def test_the_wins_go_to_the_benchmarks_page(self):
        page = readme.REPO / 'doc/benchmarks.md'
        self.assertIn(page, readme.DEFAULT_FILES)
        self.assertIn('new table', readme.replace(page.read_text(), 'wins', 'new table'))

    def test_markers_replaced(self):
        begin, end = readme.BLOCKS['wins']
        text = f'a\n{begin}\nold\n{end}\nb\n'
        self.assertEqual(readme.replace(text, 'wins', 'new'), f'a\n{begin}\nnew\n{end}\nb\n')


class Server(unittest.TestCase):
    def test_contract(self):
        server = FixtureServer(HERE / 'tasks/fixtures')
        server.meta_dir = '/tmp/x'
        try:
            self.assertIn('benchLog', urllib.request.urlopen(server.base + '/log.js').read().decode())
            self.assertEqual(json.load(urllib.request.urlopen(server.base + '/meta')), {'fixtureDir': '/tmp/x'})
            request = urllib.request.Request(server.base + '/log', json.dumps({'event': 'e', 'k': 1}).encode(),
                                             {'Content-Type': 'application/json'})
            self.assertEqual(json.load(urllib.request.urlopen(request)), {'ok': True})
            body = urllib.parse.urlencode([('name', 'Ada'), ('t', 'a'), ('t', 'b')]).encode()
            echoed = urllib.request.urlopen(server.base + '/echo', body).read().decode()
            self.assertIn('<pre id="echo-json">', echoed)
            self.assertIn('&quot;received&quot;', echoed)
            self.assertEqual(server.take(), [{'event': 'e', 'k': 1},
                                             {'event': 'echo', 'form': {'name': 'Ada', 't': ['a', 'b']}}])
            self.assertEqual(server.take(), [])
        finally:
            server.close()


if __name__ == '__main__':
    unittest.main()
