"""Contract checks for the VM oracle harnesses, even without GNU installed."""
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import bench
import check_lang
import check_source_corpus
import reader_oracle

TOOLS = Path(__file__).resolve().parent


class OracleCommands(unittest.TestCase):
    def test_live_probes_require_the_project_oracle(self):
        run = ['--binary', 'vm', '--output', 'unused']
        record = ['vm', '--gnu-root', '.', '--record', 'unused']
        commands = [
            ('annotation_m1_oracle', []),
            ('check_source', run),
            ('check_source_corpus', run),
            ('prove_source_task', run),
            ('reader_oracle', ['--romacs', *record]),
            ('reader_oracle', ['--vm2', *record]),
            ('reader_load_probe/drive', ['vm', 'input.el']),
        ]
        for script, args in commands:
            path = TOOLS / f'{script}.py'
            with (self.subTest(script=script, args=args), patch.dict(os.environ),
                  patch.object(sys, 'path', sys.path.copy()),
                  patch.object(sys, 'argv', [str(path), *args]),
                  patch.object(subprocess, 'Popen', side_effect=AssertionError('started a process'))):
                os.environ.pop('ROMACS_GNU_ORACLE', None)
                os.environ.pop('ROMACS_FORCE_ORACLE_PATH', None)
                with self.assertRaisesRegex(SystemExit, 'ROMACS_GNU_ORACLE'):
                    runpy.run_path(str(path), run_name='__main__')

    def test_explicit_oracle_must_also_be_an_absolute_path_to_the_pin(self):
        with self.assertRaisesRegex(SystemExit, 'absolute path'):
            bench.gnu_identity('relative')
        stale = subprocess.CompletedProcess([], 0, stdout='{"version":"32.0.50","revision":"other"}')
        with patch.object(subprocess, 'run', return_value=stale) as probe:
            with self.assertRaisesRegex(SystemExit, "emacs-repository-version 'other'"):
                bench.gnu_identity(sys.executable)
        self.assertEqual(probe.call_args.args[0][0], sys.executable)

    def test_compatibility_version_is_checked_independently_of_the_pin(self):
        with patch.object(bench, 'gnu_identity', return_value={'version': '31.1'}):
            with self.assertRaisesRegex(RuntimeError, 'GNU 32.0.50 required'):
                bench.gnu_version()

    def test_reader_refuses_to_label_recordings_with_another_source_revision(self):
        with (patch.object(reader_oracle, 'gnu_identity', return_value={'revision': 'pinned'}),
              patch.object(subprocess, 'check_output', return_value='other\n')):
            with self.assertRaisesRegex(SystemExit, '--gnu-root is at other'):
                reader_oracle.record(None, TOOLS, {})

    def test_historical_corpus_needs_both_crates(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for name in ('romacs-oracle-tests', 'romacs-melpa-tests'):
                directory = root / 'crates' / name
                directory.mkdir(parents=True)
                with self.assertRaisesRegex(SystemExit, name):
                    check_source_corpus.corpus(root)
                (directory / 'example.el').write_text('(+ 1 2)')
            self.assertEqual(len(check_source_corpus.corpus(root)), 2)

    def test_vm_must_signal_the_gnu_condition(self):
        error = b'romacs-vm: (void-variable i)'
        for status, output, message, passed in [
                (1, b'', error, True), (0, b'', error, False), (1, b'value', error, False),
                (1, b'', b'romacs-vm: (void-function i)', False),
                (1, b'', b'other: (void-variable i)', False), (1, b'', error[:-1], False)]:
            with self.subTest(status=status, output=output, message=message):
                result = subprocess.CompletedProcess([], status, stdout=output, stderr=message)
                self.assertEqual(check_lang.signalled(result, 'void-variable'), passed)


if __name__ == '__main__':
    unittest.main()
