"""Each benchmark takes its inputs from the caller, including in a clean checkout."""
import os
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import patch

import eval_bench
import perf_bench


class BenchmarkCommands(unittest.TestCase):
    def test_perf_expands_the_supplied_case_before_reading_it(self):
        body = '(let ((x N)) (1+ x))'
        with patch.object(perf_bench, 'read_form', side_effect=StopIteration) as read:
            with self.assertRaises(StopIteration):
                perf_bench.perf_case('letbind', 23, body, 'vm2', 'romacs-vm', self.fail)
        read.assert_called_once_with('(let ((x 23)) (1+ x))')

    def test_perf_cannot_summarize_an_empty_selection(self):
        with self.assertRaisesRegex(RuntimeError, 'no .*cases'):
            perf_bench.summarize(dict(complete=True, cases=[], samples=[]))

    def test_eval_source_switch_accepts_the_old_spelling(self):
        args = ['eval_bench.py', '--source', 'cases.py', '--output', 'unused']
        for flags in ([], ['--romacs-source'], ['--vm2-source']):
            with self.subTest(flags=flags), patch.object(sys, 'argv', args + flags):
                self.assertEqual(eval_bench.options().romacs_source, bool(flags))

    def test_slope_commands_describe_their_inputs_without_a_local_setup(self):
        env = os.environ.copy()
        env.pop('ROMACS_GNU_ORACLE', None)
        for script in ('bench', 'eval_bench', 'memory_bench', 'perf_bench',
                       's6_eval_calibration', 'sbcl_eval_calibration'):
            with self.subTest(script=script):
                path = Path(__file__).with_name(f'{script}.py')
                result = subprocess.run([sys.executable, '-B', path, '--help'],
                                        env=env, text=True, capture_output=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn('--source SOURCE', result.stdout)
                self.assertIn('--output OUTPUT', result.stdout)


if __name__ == '__main__':
    unittest.main()
