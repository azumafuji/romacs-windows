"""Argument routing in the checkout launcher, without a build or a server."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

LAUNCHER = Path(__file__).resolve().parents[1] / 'romacs'


class Launcher(unittest.TestCase):
    def launch(self, *args, server='work', standalone=False):
        with tempfile.TemporaryDirectory() as home:
            binary = Path(home) / 'release/romacs-vm-gui'
            binary.parent.mkdir()
            binary.write_text('#!/bin/sh\nprintf "%s\\n" "$@" >"$HOME/args"\necho reply\necho diagnostic >&2\n')
            binary.chmod(0o755)
            env = dict(PATH=os.environ['PATH'], HOME=home, ROMACS_NO_BUILD='1',
                       ROMACS_TARGET_DIR=home, ROMACS_SERVER=server)
            result = subprocess.run([LAUNCHER, *args], env=env, capture_output=True, text=True, check=True)
            if standalone:
                log = Path(home) / '.local/state/romacs/romacs.log'
                self.assertEqual(result.stdout, '')
                self.assertEqual(result.stderr, f'romacs: log {log}\n')
                self.assertEqual(log.read_text(), 'diagnostic\n')
            else:
                self.assertEqual(result.stdout, 'reply\n')
            return (Path(home) / 'args').read_text().splitlines()

    def test_skip_init_starts_a_fresh_session(self):
        for option in ('-q', '-Q', '--no-init', '--no-init-file', '-no-init-file', '--quick', '-quick'):
            args = [option, '+42:3', 'notes file']
            with self.subTest(option=option):
                self.assertEqual(self.launch(*args, standalone=True), ['--loadup', *args])

    def test_standalone_modes_keep_their_default_launch(self):
        self.assertEqual(self.launch('-q', server='off', standalone=True), ['-q'])
        for args in (['-Q', '--wayland', 'socket'], ['--world-build', '-q']):
            with self.subTest(args=args):
                self.assertEqual(self.launch(*args, standalone=True), args)

    def test_explicit_server_wins(self):
        args = ['-q', '--server', 'other', 'notes']
        self.assertEqual(self.launch(*args), args)

    def test_literals_and_values_stay_with_the_server(self):
        for args in (['--', '-q'], ['a -Q file'], ['--eval', '-q']):
            with self.subTest(args=args):
                self.assertEqual(self.launch(*args), ['--server', 'work', *args])

    def test_batch_keeps_stdout(self):
        for flag in ('-L', '--file', '--title'):
            args = [flag, '--server=work', '--batch', '--eval', '(princ 42)']
            self.assertEqual(self.launch(*args), args)
        for switch in ('--batch', '-batch'):
            args = [switch, '--eval', '(princ (+ 2 2))']
            self.assertEqual(self.launch(*args), args)

    def test_help_never_contacts_a_server(self):
        for option in ('--help', '--help-all'):
            self.assertEqual(self.launch(option), [option])
