"""Separate gate suites use their own builds and exact Nextest selections."""
from argparse import Namespace
import json
import os
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest
from unittest import mock

GATE = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'gate'), run_name='gate')


class FeatureTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.path = self.root / 'tools/lib/feature_tests.txt'
        self.path.parent.mkdir(parents=True)
        self.path.write_text('# Feature, binary ID and reason.\n')
        self.metadata = {
            'workspace_members': ['vm', 'gui'],
            'packages': [
                dict(id='vm', name='romacs-vm', features={'example': []}),
                dict(id='gui', name='romacs-vm-gui', features={'example': []}),
                dict(id='dep', name='dependency', features={'example': []}),
            ],
        }

    def plan(self, *rows):
        with self.path.open('a') as file:
            file.writelines(row + '\n' for row in rows)
        entries = GATE['feature_tests'](self.root)
        return GATE['feature_plan'](entries, self.metadata)

    def test_comments_and_whitespace_and_multiple_binaries(self):
        self.assertEqual(self.plan(
            ' romacs-vm/example romacs-vm::l1_substrate # substrate',
            '',
            'romacs-vm/example\tromacs-vm::l1_layout  # layout'),
            {'romacs-vm/example': ('romacs-vm::l1_layout', 'romacs-vm::l1_substrate')})

    def test_malformed_line_reports_the_list(self):
        with self.assertRaisesRegex(ValueError, r'feature_tests\.txt:2:'):
            self.plan('romacs-vm/example romacs-vm::l1_substrate')

    def test_missing_feature_fails_before_feature_commands(self):
        for feature, binary in [('romacs-vm/l1', 'romacs-vm::substrate'),
                                ('dependency/example', 'dependency')]:
            with self.subTest(feature=feature):
                self.path.write_text('')
                with self.assertRaisesRegex(ValueError, f'workspace does not declare {feature}'):
                    self.plan(f'{feature} {binary} # feature test')

    def test_empty_list_starts_no_commands_or_suites(self):
        plan, suites = self.plan(), {}
        with mock.patch('subprocess.Popen') as process:
            self.assertEqual(GATE['run_feature_suites'](self.root, self.root, self.root,
                                                       plan, 'all()', self.root / 'target',
                                                       {}, suites, 1, 0), [])
        process.assert_not_called()
        self.assertEqual(suites, {})
        self.assertFalse((self.root / 'nextest.toml').exists())

    def test_unenabled_test_target_is_not_requested_explicitly_by_default(self):
        metadata = {'packages': [dict(id='pkg', name='pkg', targets=[
            dict(name='ordinary', kind=['test']),
            {'name': 'feature_test', 'kind': ['test'], 'required-features': ['opt-in']},
        ])]}
        self.assertEqual(GATE['test_targets'](metadata, {'pkg'}, {('pkg', 'folded')}),
                         ['--lib', '--bins', '--test', 'ordinary'])
        metadata['resolve'] = {'nodes': [dict(id='pkg', features=['opt-in'])]}
        self.assertEqual(GATE['test_targets'](metadata, {'pkg'}, {('pkg', 'folded')}),
                         ['--lib', '--bins', '--test', 'feature_test', '--test', 'ordinary'])

    def test_one_feature_checks_the_workspace_and_runs_only_its_binaries(self):
        commands = GATE['feature_commands'](
            'romacs-vm/example', ('romacs-vm', 'romacs-vm::l1_substrate'),
            'test(foo) | test(bar)', ['--locked', '--offline'], ['cargo', 'nextest'], 3, 2)
        check, listing, run = commands
        self.assertEqual(check, ['cargo', 'check', '--workspace', '--all-targets',
                                 '--profile', 'gate', '--locked', '--offline',
                                 '--features', 'romacs-vm/example'])
        for command in listing, run:
            self.assertIn('--lib', command)
            self.assertEqual(command[command.index('--test') + 1], 'l1_substrate')
            self.assertEqual(command[command.index('--features') + 1], 'romacs-vm/example')
            self.assertEqual(command[command.index('-E') + 1],
                             '(test(foo) | test(bar)) & '
                             '(binary_id(=romacs-vm) | binary_id(=romacs-vm::l1_substrate))')
        self.assertEqual(run[run.index('--test-threads') + 1], '3')
        self.assertEqual(run[run.index('--retries') + 1], '0')
        self.assertEqual(run[run.index('--stress-count') + 1], '2')

    def test_two_features_have_independent_checks_and_runs(self):
        plan = self.plan('romacs-vm/example romacs-vm::l1_layout # layout',
                         'romacs-vm-gui/example romacs-vm-gui::sample # example')
        commands = [GATE['feature_commands'](feature, binaries, 'all()', [], ['cargo', 'nextest'], 1, 1)
                    for feature, binaries in plan.items()]
        self.assertEqual([(check[-1], run[run.index('-E') + 1])
                          for check, _, run in commands],
                         [('romacs-vm-gui/example', '(all()) & (binary_id(=romacs-vm-gui::sample))'),
                          ('romacs-vm/example', '(all()) & (binary_id(=romacs-vm::l1_layout))')])

    def test_feature_tmpdirs_fit_within_the_default_suite_path_budget(self):
        long_name = 'x' * 40
        self.metadata['packages'][0]['features'][long_name] = []
        plan = self.plan('romacs-vm/example romacs-vm # short feature name',
                         f'romacs-vm/{long_name} romacs-vm # long feature name')
        suites = GATE['workspace_suites'](self.metadata)
        threads = dict.fromkeys(suites, 1)
        run_dir, scratch = self.root / 'run', self.root / 'scratch'
        run_dir.mkdir()
        (self.root / 'Cargo.toml').touch()
        listing = mock.Mock(return_value={'romacs-vm': {'testcases': {}}})
        with mock.patch.dict(GATE['inner'].__globals__, {
            'list_suite': listing, 'start_suite': mock.Mock(),
            'suite_results': mock.Mock(return_value=[]),
        }):
            GATE['run_default_suites'](self.root, run_dir, scratch, suites, [], 'all()', threads, 1, 0)
            GATE['run_feature_suites'](self.root, run_dir, scratch, plan, 'all()', self.root / 'target',
                                      threads, suites, 1, 0)
        paths = {suite: env['TMPDIR'] for _, _, suite, _, env in (call.args for call in listing.call_args_list)}

        short_suite, long_suite = 'feature-romacs-vm+example', f'feature-romacs-vm+{long_name}'
        self.assertEqual(set(paths), set(suites) | {short_suite, long_suite})
        lengths = {suite: len(os.fsencode(path)) for suite, path in paths.items()}
        self.assertLessEqual(max(lengths.values()), max(lengths[suite] for suite in suites))
        self.assertEqual(lengths[short_suite], lengths[long_suite])
        self.assertEqual(len(set(paths.values())), len(paths))


class GateFixture(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.src = self.root / 'source'
        self.target = self.root / 'target'
        self.run_dir = self.root / 'run'
        self.enterContext(mock.patch.dict(os.environ, {'CARGO_TARGET_DIR': str(self.target),
                                                       'CARGO_HOME': str(self.root / 'cargo')}))
        self.enterContext(mock.patch.dict(GATE['inner'].__globals__, {
            'CACHE': self.root / 'cache', 'SHORT': self.root / 'scratch', 'SCCACHE': '/usr/bin/env',
            'environment_identity': lambda *_: ('fixture', {}, {}),
        }))
        self.write('Cargo.toml', '[workspace]\nmembers=["vm", "helper"]\nresolver="2"\n'
                   '[profile.gate]\ninherits="test"\n')
        self.write('vm/Cargo.toml', '[package]\nname="romacs-vm"\nversion="0.1.0"\nedition="2024"\n'
                   '[features]\nl1=[]\n[dependencies]\nhelper={path="../helper"}\n'
                   '[[test]]\nname="substrate"\nrequired-features=["l1"]\n'
                   '[[test]]\nname="sibling"\nrequired-features=["l1"]\n')
        self.write('helper/Cargo.toml', '[package]\nname="helper"\nversion="0.1.0"\nedition="2024"\n')
        self.write('vm/build.rs', 'fn main() {\n'
                   '    if cfg!(feature = "l1") {\n'
                   '        assert!(std::env::var("CARGO_TARGET_DIR").unwrap().ends_with("-features"));\n'
                   '    }\n'
                   '}\n')
        self.write('helper/src/lib.rs', '#[test] fn helper_test() {}\n')
        self.write('vm/src/main.rs', 'fn main() { println!("{}", cfg!(feature = "l1")); }\n')
        self.write('vm/tests/default.rs', '#[test] fn default_test() {}\n')
        self.write('vm/tests/sibling.rs', '#[test] fn unwanted_binary() { panic!("sibling ran"); }\n')
        self.write('tools/lib/test_modules.py', 'print("romacs-vm folded")\n')
        self.write('tools/lib/feature_tests.txt',
                   'romacs-vm/l1 romacs-vm::substrate # feature-only cases\n'
                   'romacs-vm/l1 romacs-vm::sibling # sibling target\n')
        self.git('init', '-q')
        subprocess.run(['cargo', 'generate-lockfile', '--offline'], cwd=self.src,
                       env=GATE['env'](self.src), check=True, capture_output=True)

    def write(self, name, text):
        path = self.src / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def git(self, *args):
        return subprocess.check_output(['git', '-c', 'user.email=test@example.invalid',
                                        '-c', 'user.name=Fixture', '-c', 'commit.gpgsign=false', *args],
                                       cwd=self.src, text=True).strip()

    def run_gate(self, body, expr=None, mode='focused'):
        self.write('vm/tests/substrate.rs',
                   f'#[test] fn feature_only() {{ {body} }}\n'
                   '#[test] fn excluded() { panic!("excluded test ran"); }\n')
        self.git('add', '.')
        self.git('commit', '-qm', 'fixture')
        expr = expr or ('(binary_id(=romacs-vm::substrate) | binary_id(=romacs-vm::sibling))'
                        ' & not (test(=excluded) | binary_id(=romacs-vm::sibling))')
        args = Namespace(worktree=str(self.src), run_dir=str(self.run_dir), group='fixture',
                         tree=self.git('rev-parse', 'HEAD^{tree}'), mode=mode,
                         expr=expr, oracle='/bin/true', threads=1, display_threads=1, repeat=1, require=[])
        rc = GATE['inner'](args)
        return rc, json.loads((self.run_dir / 'receipt.json').read_text())


class FeatureGate(GateFixture):
    def test_feature_only_body_is_selected_and_leaves_shared_executable_intact(self):
        rc, receipt = self.run_gate('')
        self.assertEqual(rc, 0, receipt)
        self.assertEqual(receipt['passed'], ['romacs-vm::substrate$feature_only'])
        self.assertEqual(receipt['selected'], {'vm': 0, 'feature-romacs-vm+l1': 1})
        self.assertEqual(subprocess.check_output([self.target / 'gate/romacs-vm'], text=True).strip(),
                         'false')
        feature_executable = self.target.with_name('target-features') / 'gate/romacs-vm'
        self.assertEqual(subprocess.check_output([feature_executable], text=True).strip(), 'true')

    def test_failing_feature_body_turns_the_gate_red(self):
        rc, receipt = self.run_gate('panic!("selected feature failure");')
        self.assertEqual(rc, 1)
        self.assertEqual(receipt['verdict'], 'RED')
        self.assertTrue(receipt['complete'], receipt)
        self.assertEqual(receipt['outcomes']['feature-romacs-vm+l1']['failed'], 1)
        self.assertEqual((self.run_dir / 'failures.txt').read_text(),
                         'romacs-vm::substrate$feature_only\n')

    def test_a_filter_without_feature_matches_keeps_the_default_result(self):
        rc, receipt = self.run_gate('panic!("unselected feature test");', 'test(=default_test)')
        self.assertEqual(rc, 0, receipt)
        self.assertEqual(receipt['selected'], {'vm': 1})
        self.assertFalse((self.run_dir / 'feature-romacs-vm+l1-check.log').exists())


class NonincrementalGate(GateFixture):
    def setUp(self):
        super().setUp()
        tools = Path(__file__).resolve().parents[1]
        for name in ('impact.py', 'git_changes.py'):
            self.write(f'tools/lib/{name}', (tools / 'lib' / name).read_text())
        self.write('tools/lib/test_modules.py', 'if __name__ == "__main__": print("romacs-vm folded")\n')
        self.write('tools/lib/nonincremental_tests.txt',
                   'romacs-vm::default cost # instruction budget\n')
        self.write('vm/tests/default.rs',
                   '#[test] fn default_test() {}\n'
                   '#[test] fn cost() {\n'
                   '    assert_eq!(option_env!("CARGO_INCREMENTAL"), Some("0"));\n'
                   '    assert!(std::env::current_exe().unwrap().to_str().unwrap()\n'
                   '            .contains("/target/gate/"));\n'
                   '}\n')
        self.write('helper/src/lib.rs',
                   '#[test] fn cost() { assert_eq!(option_env!("CARGO_INCREMENTAL"), Some("0")); }\n')

    def test_exact_case_runs_nonincrementally_in_default_target_once(self):
        rc, receipt = self.run_gate('', 'test(=default_test) | test(=cost)')
        self.assertEqual(rc, 0, receipt)
        self.assertEqual(receipt['selected'], {'vm': 3})
        self.assertEqual(receipt['passed'], ['helper::helper$cost', 'romacs-vm::default$cost',
                                             'romacs-vm::default$default_test'])
        self.assertFalse(self.target.with_name('target-nonincremental').exists())

    def assert_no_nonincremental_build(self, expr, mode='focused'):
        rc, receipt = self.run_gate('', expr, mode)
        self.assertEqual(rc, 0, receipt)
        self.assertNotIn('nonincremental', receipt['suites'])
        self.assertFalse(self.target.with_name('target-nonincremental').exists())

    def test_focused_filter_can_miss_every_listed_test(self):
        self.assert_no_nonincremental_build('test(=default_test)')

    def test_nightly_exact_exclusion_skips_the_nonincremental_build(self):
        self.write('tools/lib/feature_tests.txt', '')
        self.assert_no_nonincremental_build(
            'all() & not (binary_id(=romacs-vm::default) & test(=cost))', 'full')

    def assert_unresolved_entries(self, expr, *entries):
        rc, receipt = self.run_gate('panic!("feature test must not run");', expr, 'full')
        self.assertEqual(rc, 1, receipt)
        self.assertFalse(receipt['complete'], receipt)
        self.assertIn('tools/lib/nonincremental_tests.txt', receipt['reason'])
        for entry in entries:
            self.assertIn(entry, receipt['reason'])
        self.assertFalse((self.run_dir / 'vm.jsonl').exists())
        self.assertFalse(self.target.with_name('target-features').exists())

    def test_stale_entries_are_rejected_even_when_excluded(self):
        entries = ('romacs-vm::default old_cost', 'romacs-vm::default moved_cost')
        self.write('tools/lib/nonincremental_tests.txt',
                   ''.join(f'{entry} # instruction budget\n' for entry in entries))
        self.assert_unresolved_entries(
            'all() & not (binary_id(=romacs-vm::default) | binary_id(=romacs-vm::substrate)'
            ' | binary_id(=romacs-vm::sibling))', *entries)

    def test_a_feature_only_entry_is_rejected_before_any_test_runs(self):
        entry = 'romacs-vm::substrate feature_only'
        self.write('tools/lib/nonincremental_tests.txt', f'{entry} # instruction budget\n')
        self.assert_unresolved_entries('binary_id(=romacs-vm::substrate) & test(=feature_only)', entry)
        receipt = json.loads((self.run_dir / 'receipt.json').read_text())
        self.assertIn('feature-only', receipt['reason'].lower())

    def test_filtered_full_can_select_only_cost_tests(self):
        rc, receipt = self.run_gate('', 'binary_id(=romacs-vm::default) & test(=cost)', 'full')
        self.assertEqual(rc, 0, receipt)
        self.assertEqual(receipt['selected'], {'vm': 1})
        self.assertEqual(receipt['tier'], 1)
        self.assertFalse(self.target.with_name('target-nonincremental').exists())

    def test_filtered_full_rejects_a_filter_that_selects_nothing(self):
        rc, receipt = self.run_gate('', 'test(=absent)', 'full')
        self.assertEqual(rc, 1, receipt)
        self.assertTrue(receipt['complete'], receipt)
        self.assertEqual(receipt['reason'], 'no tests matched the filter')

    def test_unfiltered_full_counts_cost_tests_in_their_original_suite(self):
        self.write('tools/lib/feature_tests.txt', '')
        self.write('helper/src/lib.rs', '')
        source = (self.src / 'vm/tests/default.rs').read_text()
        self.write('vm/tests/default.rs', source.replace('#[test] fn default_test() {}\n', ''))
        rc, receipt = self.run_gate('', 'all()', 'full')
        self.assertEqual(rc, 0, receipt)
        self.assertEqual(receipt['selected'], {'vm': 1})
        self.assertEqual(receipt['tier'], 2)

    def test_an_ignored_folded_test_resolves_without_being_selected(self):
        self.write('vm/tests/folded.rs', '#[test] #[ignore] fn ignored_cost() { panic!(); }\n')
        self.write('vm/tests/all.rs', '#[path = "folded.rs"] mod folded;\n')
        self.write('tools/lib/nonincremental_tests.txt',
                   'romacs-vm::all folded::ignored_cost # instruction budget\n')
        self.assert_no_nonincremental_build('test(=default_test)')

    def test_failing_nonincremental_case_turns_the_gate_red(self):
        self.write('vm/tests/default.rs', '#[test] fn cost() { panic!("measured regression"); }\n')
        rc, receipt = self.run_gate('', 'binary_id(=romacs-vm::default)')
        self.assertEqual(rc, 1)
        self.assertTrue(receipt['complete'], receipt)
        self.assertEqual(receipt['outcomes']['vm']['failed'], 1)
        self.assertEqual((self.run_dir / 'failures.txt').read_text(), 'romacs-vm::default$cost\n')


if __name__ == '__main__':
    unittest.main()
