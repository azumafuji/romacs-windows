#!/usr/bin/env python3
"""tools/lib/gate_evidence.py: a full receipt stands for dev-check's tests
only when it is whole and green and passed each test the stage would run."""
import copy
import hashlib
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools/lib'))
import gate_evidence  # noqa: E402
import impact  # noqa: E402

FILES = {
    'tools/lib/nonincremental_tests.txt': 'romacs-vm tests::counted  # library\n'
                                          'romacs-vm::all eval_depth::deep  # folded\n'
                                          'romacs-vm::primitive_call_cost cheap  # standalone\n'
                                          'romacs-vm-gui::all scaling::probes  # editor\n',
    'crates/romacs-vm/tests/all/standalone.txt': 'primitive_call_cost: counts instructions\n',
    'crates/romacs-vm/tests/eval_depth.rs': '',
    'crates/romacs-vm/tests/advised_commands.rs': '#[path = "support/gnu_lisp.rs"]\nmod gnu_lisp;\n',
    'crates/romacs-vm/tests/primitive_call_cost.rs': '',
    'crates/romacs-vm/tests/rules.rs': '',
    'crates/romacs-vm/tests/slow.rs': '',
    'crates/romacs-vm-gui/tests/all/standalone.txt': '',
    'crates/romacs-vm-gui/tests/lisp_tree_compiles.rs': '',
    'crates/romacs-vm-gui/tests/compiled_lisp_install.rs': '',
}
TARGETS = {
    'romacs-vm': [('romacs-vm', 'bin'), ('romacs_vm', 'lib'), ('all', 'test'), ('gnu', 'test'),
                  ('primitive_call_cost', 'test')],
    'romacs-vm-gui': [('romacs_vm_gui', 'lib'), ('all', 'test')],
    'romacs-display-runtime': [('romacs_display_runtime', 'lib')],
    'romacs-json': [('romacs_json', 'lib'), ('compact', 'test')],
}
USERS = {'romacs-vm-gui': ('romacs-vm', 'romacs-display-runtime')}
PASSED = {
    'romacs-vm::romacs_vm$tests::counted', 'romacs-vm::romacs_vm$tests::plain', 'romacs-vm::all$eval_depth::deep',
    'romacs-vm::gnu$advised_commands::advises', 'romacs-vm::primitive_call_cost$cheap',
    'romacs-vm::all$rules::holds', 'romacs-vm-gui::all$scaling::probes', 'romacs-vm-gui::romacs_vm_gui$opens',
    'romacs-vm-gui::all$lisp_tree_compiles::compiles', 'romacs-vm-gui::all$compiled_lisp_install::installs',
    'romacs-display-runtime::romacs_display_runtime$render_thread::time_discipline_test::justified',
    'romacs-display-runtime::romacs_display_runtime$frames::draw',
    'romacs-json::compact$compacts', 'romacs-json::romacs_json$parses',
}
SUITES = {'vm': ['romacs-json', 'romacs-vm'], 'display': ['romacs-display-runtime', 'romacs-vm-gui']}
CRATE = 'crates/romacs-vm/src/lib.rs'


def receipt(passed=PASSED, **changes):
    """A full gate's receipt of PASSED, CHANGES applied."""
    counts = {suite: sum(name.split('::')[0] in packages for name in passed) for suite, packages in SUITES.items()}
    return {'schema': 2, 'verdict': 'GREEN', 'complete': True, 'mode': 'full', 'expr': 'all()', 'tier': 2, 'repeat': 1,
            'reason': None, 'env_hashes': {'build': {'CARGO_INCREMENTAL': hashlib.sha256(b'0').hexdigest()}},
            'suites': copy.deepcopy(SUITES), 'selected': counts, 'passed': sorted(passed),
            'outcomes': {s: {'started': n, 'ok': n, 'failed': 0, 'timeout': 0, 'ignored': 0} for s, n in counts.items()},
            **changes}


class Validate(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        for name, text in FILES.items():
            (self.root / name).parent.mkdir(parents=True, exist_ok=True)
            (self.root / name).write_text(text)
        (self.root / 'tools/gate').symlink_to(ROOT / 'tools/gate')
        self.metadata = {'workspace_root': str(self.root), 'workspace_members': list(TARGETS), 'packages': [
            {'id': name, 'name': name, 'manifest_path': f'{self.root}/crates/{name}/Cargo.toml',
             'dependencies': [{'name': d} for d in USERS.get(name, ())],
             'targets': [{'name': t, 'kind': [kind], 'test': True} for t, kind in targets]}
            for name, targets in TARGETS.items()]}
        for name, value in (('STRUCTURAL', ('romacs-vm::rules', 'romacs-vm::slow')), ('SLOW_RULES', ('romacs-vm::slow',))):
            self.enterContext(patch.object(impact, name, value))

    def validate(self, paths, record=None, answer=None):
        answer = answer or impact.select(paths, self.root, self.metadata)
        return gate_evidence.validate(self.root, receipt() if record is None else record, self.metadata, answer)

    def refuses(self, pattern, paths=(CRATE,), record=None, **kw):
        with self.assertRaisesRegex(ValueError, pattern):
            self.validate(paths, record, **kw)

    def test_a_whole_green_receipt_covers_each_selection(self):
        for paths in ([CRATE], ['crates/romacs-display-runtime/src/lib.rs'], ['crates/romacs-vm/tests/advised_commands.rs'],
                      ['crates/romacs-vm/tests/primitive_call_cost.rs'], [CRATE, 'crates/romacs-vm/tests/gone.rs'],
                      ['tools/dev-loop'], ['Cargo.toml']):
            with self.subTest(paths=paths):
                self.assertIsNone(self.validate(paths))

    def test_left_slow_and_python_only_need_no_evidence(self):
        left = receipt({n for n in PASSED if 'compil' not in n})
        self.assertIsNone(self.validate(['crates/romacs-vm/tests/slow.rs', CRATE], left))
        self.assertIsNone(self.validate(['tools/dev-loop'], receipt(PASSED - {'romacs-vm::all$rules::holds'})))

    def test_ignored_tests_may_start_without_passing(self):
        ignored = receipt()
        ignored['outcomes']['vm'].update(ignored=2, started=ignored['outcomes']['vm']['ok'] + 3)
        self.assertIsNone(self.validate([CRATE], ignored))

    def test_malformed(self):
        for record in ([], {}, {**receipt(), 'outcomes': {}}, {**receipt(), 'env_hashes': {'test': {}}}):
            with self.subTest(record=str(record)[:60]):
                self.refuses('malformed receipt', record=record)
        twice = receipt(PASSED | {'romacs-vm::x$y'})
        twice['passed'] = sorted(PASSED) + ['romacs-vm::all$rules::holds']
        for record in ({**receipt(), 'passed': 'romacs-vm::all$a'}, receipt(PASSED | {'romacs-vm::all'}), twice):
            with self.subTest(passed=str(record['passed'])[:60]):
                self.refuses('receipt passed is not', record=record)

    def test_status_must_be_whole_green_and_nonincremental(self):
        for key, value in (('schema', 1), ('verdict', 'RED'), ('complete', False), ('mode', 'focused'), ('expr', 'x'),
                           ('tier', 1), ('repeat', 60), ('repeat', True), ('reason', 'no tests')):
            with self.subTest(key=key, value=value):
                self.refuses(f'receipt {key} is', record=receipt(**{key: value}))
        self.refuses('incremental', record=receipt(env_hashes={'build': {'CARGO_INCREMENTAL': 'x'}}))
        self.refuses('suites', record=receipt(suites={**SUITES, 'feature-romacs-vm+x': ['romacs-vm']}))

    def test_counts_must_agree(self):
        bad, late, unstarted = receipt(), receipt(), receipt()
        bad['outcomes']['vm']['failed'] = 1
        late['outcomes']['vm']['timeout'] = 1
        unstarted['outcomes']['display']['started'] = 0
        for key, value in (('ignored', -1), ('ok', 9.0), ('failed', False), ('timeout', None)):
            broken = receipt()
            broken['outcomes']['vm'][key] = value
            self.refuses('do not agree', record=broken)
        empty = {n for n in PASSED if n.split('::')[0] not in SUITES['display']}
        short = receipt()
        short['passed'] = short['passed'][1:]
        for record in (bad, late, unstarted, receipt(selected={'vm': 1, 'display': 6}), receipt(empty), short):
            with self.subTest(record=record['selected']):
                self.refuses('do not agree', record=record)
        self.refuses('outside its suites', record=receipt(PASSED | {'romacs-other::x$y'}))

    def test_each_run_needs_passed_evidence(self):
        moved = PASSED - {'romacs-vm::gnu$advised_commands::advises'} | {'romacs-vm::all$advised_commands::advises'}
        for paths, gone, pattern in (
                ([CRATE], 'romacs-vm::romacs_vm$tests::counted', r'romacs_vm\$tests::counted'),
                ([CRATE], 'romacs-vm::all$eval_depth::deep', r'all\$eval_depth::deep'),
                ([CRATE], 'romacs-vm::primitive_call_cost$cheap', r'primitive_call_cost\$cheap'),
                (['Cargo.toml'], 'romacs-vm-gui::all$scaling::probes', 'scaling::probes'),
                (['Cargo.toml'], 'romacs-vm::all$rules::holds', 'romacs-vm::rules'),
                (['crates/romacs-json/tests/compact.rs'], 'romacs-vm::all$rules::holds', 'romacs-vm::rules'),
                (['crates/romacs-json/tests/compact.rs'], 'romacs-json::compact$compacts', 'romacs-json::compact'),
                (['Cargo.toml'],
                 'romacs-display-runtime::romacs_display_runtime$render_thread::time_discipline_test::justified',
                 'romacs-display-runtime time_discipline_test'),
                (['crates/romacs-display-runtime/src/lib.rs'],
                 'romacs-display-runtime::romacs_display_runtime$render_thread::time_discipline_test::justified',
                 'romacs-display-runtime time_discipline_test')):
            with self.subTest(gone=gone):
                self.refuses(pattern, paths, receipt(PASSED - {gone}))
        self.refuses('romacs-vm::advised_commands', ['crates/romacs-vm/tests/advised_commands.rs'], receipt(moved))

    def test_a_package_run_needs_a_test_beyond_the_split_and_left_ones(self):
        self.refuses(r'romacs-vm-gui \(normal run\)', record=receipt(PASSED - {'romacs-vm-gui::romacs_vm_gui$opens'}))

    def test_file_only_run_cannot_be_empty_after_the_split(self):
        path = 'crates/romacs-vm-gui/tests/scaling.rs'
        (self.root / path).write_text('')
        self.refuses(r'romacs-vm-gui \(normal run\)', [path])

    def test_unknown_or_unsupported_selection(self):
        answer = impact.select(['crates/romacs-json/src/lib.rs'], self.root, self.metadata)
        self.refuses('outside the workspace', answer={**answer, 'packages': {'romacs-gone': 'x'}})
        json = self.metadata['packages'][3]['targets']
        for target in ({'name': 'demo', 'kind': ['example'], 'test': True},
                       {'name': 'fast', 'kind': ['test'], 'test': True, 'required-features': ['simd']}):
            with self.subTest(target=target['name']):
                json.append(target)
                self.refuses('unsupported test targets', answer=answer)
                json.pop()
        (self.root / 'tools/lib/nonincremental_tests.txt').write_text('romacs-json::gone x  # no such target\n')
        self.refuses('romacs-json::gone is no library or test target', answer=answer)
        (self.root / 'tools/lib/nonincremental_tests.txt').unlink()
        self.refuses('cannot read the tree', answer=answer)


if __name__ == '__main__':
    unittest.main()
