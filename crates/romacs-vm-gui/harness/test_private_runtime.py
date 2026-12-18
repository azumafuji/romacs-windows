"""A live harness's tree keeps HOME and its work directory out of the
editor's runtime directory, where every file is memory-only to the editor
(lisp/romacs/session/romacs-ram-files.el): no backup, no auto-save, no place in a
restart's session image (romacs#371)."""
import importlib
from pathlib import Path
import re
import sys
import tempfile
import types
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import parity_live  # noqa: E402
import perkey_live  # noqa: E402
import private_runtime  # noqa: E402

# The harnesses whose trees were the editor's runtime directory, their
# environment built in line: each now takes it from private_runtime.
MIGRATED = ('live_oracle', 'fileio_live', 'perkey_live', 'isolates_live', 'completion_perkey_live', 'g1_live',
            'g2_live', 'g3_live', 'requests_live', 'theme_scenes_live', 'theme_oracle_live', 'romacs_complete_vs_gnu',
            'user_shadowing_live', 'world_live', 'parity_live')
# A runtime directory named in a harness's own environment or a process's.
OWN_RUNTIME = re.compile(r"""['"]XDG_RUNTIME_DIR['"]\s*:|XDG_RUNTIME_DIR\s*=\s*str\(""")


class Helper(unittest.TestCase):
    def test_the_editor_runtime_is_private_and_apart_from_the_tree(self):
        with tempfile.TemporaryDirectory() as base:
            root = Path(base)
            runtime = Path(private_runtime.runtime_env(root)['XDG_RUNTIME_DIR'])
            self.assertEqual(runtime, root / 'run')
            # Made as the compositor starts, before the editor.
            self.assertFalse(runtime.exists())
            private_runtime.compositor_env({}, root)
            self.assertEqual(runtime.stat().st_mode & 0o777, 0o700)
            for path in (root / 'home', root / 'work', root / 'home/config', root):
                self.assertFalse(path.is_relative_to(runtime), path)
            # Made again, the same directory.
            self.assertEqual(private_runtime.compositor_env({}, root), {'XDG_RUNTIME_DIR': str(root)})
            self.assertEqual(runtime.stat().st_mode & 0o777, 0o700)

    def test_the_compositor_keeps_its_socket_in_the_root(self):
        with tempfile.TemporaryDirectory() as base:
            env = {'HOME': '/h', **private_runtime.runtime_env(base)}
            self.assertEqual(private_runtime.compositor_env(env, Path(base)), {'HOME': '/h', 'XDG_RUNTIME_DIR': base})
            self.assertEqual(env['XDG_RUNTIME_DIR'], f'{base}/run')


class Harnesses(unittest.TestCase):
    def assert_apart(self, env, *paths):
        runtime = Path(env['XDG_RUNTIME_DIR'])
        for path in (Path(env['HOME']), *paths):
            self.assertFalse(path.is_relative_to(runtime), path)

    def test_parity_live_s_tree(self):
        with tempfile.TemporaryDirectory() as base:
            root, home, env = parity_live.private_tree('romacs', Path(base), '/nonexistent')
            self.assert_apart(env, home, root / 'work', Path(env['TMPDIR']), Path(env['XDG_CONFIG_HOME']))

    def test_perkey_live_s_session(self):
        with tempfile.TemporaryDirectory() as base:
            for home in (None, str(Path(base) / 'shared')):
                session = perkey_live.Session(types.SimpleNamespace(tools=None, home=home), Path(base) / 'tree', False)
                env = session.env()
                self.assert_apart(env, session.root / 'work', Path(env['TMPDIR']), Path(env['XDG_STATE_HOME']))

    def test_every_migrated_harness_binds_the_helper_by_its_name(self):
        # An import put beside another must not take that one's alias.
        for name in MIGRATED:
            module = importlib.import_module(name)
            self.assertIs(getattr(module, 'private_runtime', None), private_runtime, name)
            aliases = [key for key, value in vars(module).items() if value is private_runtime]
            self.assertEqual(aliases, ['private_runtime'], name)
        self.assertIs(importlib.import_module('user_shadowing_live').ff, importlib.import_module('find_file_live'))

    def test_no_migrated_harness_names_a_runtime_of_its_own(self):
        for name in MIGRATED:
            source = (HERE / f'{name}.py').read_text()
            own = [line.strip() for line in source.splitlines()
                   if OWN_RUNTIME.search(line) and 'editor_runtime' not in line]
            self.assertEqual(own, [], name)
            self.assertIn('private_runtime.compositor_env(', source, name)


if __name__ == '__main__':
    unittest.main()
