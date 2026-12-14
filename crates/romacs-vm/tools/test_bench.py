"""Each benchmark takes its inputs from the caller, including in a clean checkout."""
import os
from pathlib import Path
import subprocess
import sys
import unittest


class BenchmarkCommands(unittest.TestCase):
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
