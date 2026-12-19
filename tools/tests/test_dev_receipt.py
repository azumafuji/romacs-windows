"""The explicit dev-check handoff from a full Rust gate."""
import argparse
import contextlib
import importlib.machinery
import importlib.util
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
loader = importlib.machinery.SourceFileLoader('dev_check', str(ROOT / 'tools/dev-check'))
check = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
loader.exec_module(check)


class Receipt(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.directory = Path(scratch.name)
        self.args = argparse.Namespace(gate_run=self.directory, gate_group=None, oracle=None)
        self.path = self.directory / 'receipt.json'
        self.path.write_text(json.dumps({'tree': '1234'}))

    def test_explicit_options_and_same_bytes(self):
        self.args.gate_group = 'my-group'
        self.args.oracle = '/pinned/emacs'

        def gate(cmd, **kwargs):
            self.assertEqual(kwargs['cwd'], ROOT)
            self.assertEqual(cmd[:-2], [sys.executable, '-B', 'tools/gate', '--group', 'my-group',
                                        '--oracle', '/pinned/emacs', 'reuse'])
            self.assertEqual(cmd[-1], 'full')
            self.path.write_text('{}')
            self.assertEqual(json.loads((Path(cmd[-2]) / 'receipt.json').read_text()), {'tree': '1234'})
            return subprocess.CompletedProcess(cmd, 0, 'gate: reuse GREEN\n', '')

        with patch.object(subprocess, 'run', gate):
            self.assertEqual(check.verified_receipt(ROOT, self.args), {'tree': '1234'})

    def test_refusal_is_incomplete_even_for_docs(self):
        for code, output in [(1, 'gate: reuse GREEN'), (0, ''), (1, 'gate: reuse refused (tree)')]:
            with self.subTest(output=output), patch.object(subprocess, 'run') as run:
                run.return_value = subprocess.CompletedProcess([], code, output, '')
                result = check.receipt_tests(ROOT, ['doc/testing.md'], self.args, 'head')
                self.assertEqual(check.report([('tests', *result)])[1], 2)
                self.assertIn('; fix:', result[2][0])
                self.assertEqual(run.call_count, 1)
                self.assertEqual(run.call_args.args[0][3], 'reuse')

    def test_full_selection_requires_coverage_and_an_unchanged_checkout(self):
        answer = {'everything': True, 'harnesses': {'world': 'everything'}}
        with patch.object(check, 'verified_receipt', return_value={'tree': '1234'}), \
             patch.object(check.impact, 'metadata_of', return_value={}), \
             patch.object(check.impact, 'select', return_value=answer), \
             patch('gate_evidence.validate') as validate, patch.object(check, 'git') as git:
            for head, dirty, status in [('head', '', 'ok'), ('other', '', 'SKIP'), ('head', ' M a', 'SKIP')]:
                git.side_effect = [argparse.Namespace(stdout=s) for s in (head, dirty)]
                result = check.receipt_tests(ROOT, ['Cargo.toml'], self.args, 'head')
                self.assertEqual(result[0], status)
                if status == 'ok':
                    self.assertIn('world', result[1])
                validate.assert_called_with(ROOT, {'tree': '1234'}, {}, answer)
            validate.side_effect = ValueError('missing pass')
            self.assertEqual(check.receipt_tests(ROOT, [], self.args, 'head')[0], 'SKIP')

    def test_incompatible_options(self):
        for args in (['--gate-run', '.', '--quick'], ['--no-tests', '--gate-run', '.'],
                     ['--gate-group', 'g'], ['--oracle', '/emacs'], ['--gate-group', ''], ['--oracle', ''],
                     ['--gate-run', '.', '--gate-group', ''], ['--gate-run', '.', '--oracle', '']):
            with self.subTest(args=args), patch.object(sys, 'argv', ['dev-check', *args]), \
                 contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as error:
                with patch.object(check, 'gate', side_effect=AssertionError('accepted invalid options')):
                    check.main()
            self.assertEqual(error.exception.code, 2)


if __name__ == '__main__':
    unittest.main()
