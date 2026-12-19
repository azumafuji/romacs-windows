#!/usr/bin/env python3
"""tools/git-setup, on a fixture repository: the retired merge drivers it
removes, and the hook that lets beta only move forward and master only on
promotion, and the hook that refuses commits in the parked main checkout."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[2]


def run(root, *args, check=True, env=None):
    result = subprocess.run(args, cwd=root, env=env, stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True)
    if check and result.returncode:
        raise RuntimeError(f'{args!r}: {result.returncode}\n{result.stdout}')
    return result


def git(root, *args, **kwargs):
    return run(root, 'git', *args, **kwargs)


def main_commit_allowed(allowed=True):
    """The environment, with ROMACS_ALLOW_MAIN_COMMIT=1 only when ALLOWED."""
    env = {k: v for k, v in os.environ.items() if k != 'ROMACS_ALLOW_MAIN_COMMIT'}
    if allowed:
        env['ROMACS_ALLOW_MAIN_COMMIT'] = '1'
    return env


class GitSetupTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix='git-setup-test-', dir=os.environ.get('TMPDIR'))
        self.root = Path(self.tmp.name) / 'repo'
        self.root.mkdir()
        git(self.root, 'init', '-q')
        (self.root / 'tools').mkdir()
        shutil.copy2(ROOT / 'tools/git-setup', self.root / 'tools/git-setup')
        shutil.copytree(ROOT / 'tools/hooks', self.root / 'tools/hooks')
        for key, value in (('user.name', 'Setup fixture'), ('user.email', 'setup@example.invalid'),
                           ('commit.gpgsign', 'false')):
            git(self.root, 'config', '--local', key, value)
        git(self.root, 'add', '.')
        git(self.root, 'commit', '-qm', 'Fixture base')

    def tearDown(self):
        self.tmp.cleanup()

    def session(self, *args, land=None):
        """git ARGS with ROMACS_LAND only as LAND says: its status and output."""
        env = {k: v for k, v in os.environ.items() if k != 'ROMACS_LAND'}
        if land is not None:
            env['ROMACS_LAND'] = land
        result = git(self.root, *args, check=False, env=env)
        return result.returncode, result.stdout

    def commit(self, message):
        """Commit MESSAGE in the fixture's main checkout, as meant."""
        git(self.root, 'commit', '-q', '--allow-empty', '-m', message, env=main_commit_allowed())
        return git(self.root, 'rev-parse', 'HEAD').stdout.strip()

    def test_setup_removes_the_retired_merge_drivers(self):
        retired = (('merge.romacs-derived.driver', 'python3 tools/derived driver %A %B'),
                   ('alias.merge-derived', '!python3 tools/derived merge'),
                   ('merge.romacs-floors.driver', 'python3 -B tools/lib/smells.py merge %O %A %B'),
                   ('merge.romacs-unsafe-floors.driver', 'python3 -B tools/lib/unsafe_census.py merge %O %A %B'))
        for key, value in retired:
            git(self.root, 'config', '--local', key, value)
        run(self.root, sys.executable, 'tools/git-setup')
        for key, _ in retired:
            self.assertNotEqual(git(self.root, 'config', '--local', key, check=False).returncode, 0, key)
        run(self.root, sys.executable, 'tools/git-setup')                 # once more: nothing left to remove

    def test_setup_installs_the_hook_that_moves_beta_only_forward(self):
        git(self.root, 'branch', '-M', 'master')
        run(self.root, sys.executable, 'tools/git-setup', 'setup')
        base = git(self.root, 'rev-parse', 'HEAD').stdout.strip()
        self.assertEqual(self.session('branch', 'beta', base)[0], 0)
        git(self.root, 'checkout', '-q', '-b', 'lane')
        intermediate = self.commit('First part')
        ahead = self.commit('Lane work')
        self.assertEqual(self.session('update-ref', 'refs/heads/beta', ahead, base)[0], 0)  # forward
        code, said = self.session('update-ref', 'refs/heads/beta', ahead, base)         # beta moved meanwhile
        self.assertNotEqual(code, 0)
        self.assertIn('but expected', said)
        git(self.root, 'checkout', '-q', '--orphan', 'other')
        apart = self.commit('Unrelated')
        code, said = self.session('update-ref', 'refs/heads/beta', apart, ahead)        # not a fast-forward
        self.assertNotEqual(code, 0)
        self.assertIn('only moves forward', said)
        code, said = self.session('update-ref', 'refs/heads/beta', base)                # backward, no old value
        self.assertNotEqual(code, 0)
        self.assertIn('only moves forward', said)
        code, said = self.session('update-ref', '-d', 'refs/heads/beta')
        self.assertNotEqual(code, 0)
        self.assertIn('never deleted', said)
        self.assertEqual(self.session('update-ref', 'refs/heads/lane', apart)[0], 0)      # any other branch moves
        master = 'refs/heads/master'
        code, said = self.session('update-ref', master, ahead)
        self.assertNotEqual(code, 0)
        self.assertIn('promote', said)
        for ref, target in [(master, intermediate), (master, apart), (master, '0' * 40), ('refs/heads/beta', base)]:
            self.assertNotEqual(self.session('update-ref', ref, target, land='1')[0], 0)
        self.assertEqual(self.session('update-ref', master, ahead, land='1')[0], 0)
        self.assertNotEqual(self.session('update-ref', master, base, land='1')[0], 0)
        self.assertEqual(self.session('pack-refs', '--all')[0], 0)                      # storage only
        self.assertEqual(self.session('gc', '-q')[0], 0)
        self.assertEqual(git(self.root, 'rev-parse', 'beta').stdout.strip(), ahead)

    def test_the_parked_checkout_follows_beta(self):
        base = git(self.root, 'rev-parse', 'HEAD').stdout.strip()
        git(self.root, 'branch', 'beta', base)
        run(self.root, sys.executable, 'tools/git-setup')
        self.assertNotEqual(git(self.root, 'symbolic-ref', '-q', 'HEAD', check=False).returncode, 0)
        lane = Path(self.tmp.name) / 'lane'
        git(self.root, 'worktree', 'add', '-q', '-b', 'lane', str(lane), 'beta')
        ahead = self.commit_in(lane, 'Lane work')
        git(lane, 'update-ref', 'refs/heads/beta', ahead, base)
        self.assertEqual(git(self.root, 'rev-parse', 'HEAD').stdout.strip(), ahead)
        (self.root / 'tools/git-setup').write_text('changed')               # a change keeps it behind
        later = self.commit_in(lane, 'More lane work')
        said = git(lane, 'update-ref', 'refs/heads/beta', later, ahead).stdout
        self.assertEqual(git(self.root, 'rev-parse', 'HEAD').stdout.strip(), ahead)
        self.assertIn('stays behind beta', said)

    def test_commits_go_to_linked_worktrees_not_the_main_checkout(self):
        base = git(self.root, 'rev-parse', 'HEAD').stdout.strip()
        git(self.root, 'branch', 'beta', base)
        run(self.root, sys.executable, 'tools/git-setup')
        self.assertTrue((self.root / '.git/hooks/pre-commit').exists())
        git(self.root, 'checkout', '-q', '-b', 'stray')
        refused = git(self.root, 'commit', '-q', '--allow-empty', '-m', 'In main',
                      check=False, env=main_commit_allowed(False))
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn('linked worktree', refused.stdout)
        self.assertEqual(git(self.root, 'rev-parse', 'HEAD').stdout.strip(), base)
        self.commit('Meant for main')                                       # ROMACS_ALLOW_MAIN_COMMIT=1
        self.assertNotEqual(git(self.root, 'rev-parse', 'HEAD').stdout.strip(), base)
        lane = Path(self.tmp.name) / 'lane'
        git(self.root, 'worktree', 'add', '-q', '-b', 'lane', str(lane), 'beta')
        linked = git(lane, 'commit', '-q', '--allow-empty', '-m', 'Lane work',
                     check=False, env=main_commit_allowed(False))
        self.assertEqual(linked.returncode, 0, linked.stdout)

    def test_core_hooks_path_leaves_the_hooks_uninstalled(self):
        git(self.root, 'config', '--local', 'core.hooksPath', 'elsewhere')
        said = run(self.root, sys.executable, 'tools/git-setup').stdout
        self.assertIn('pre-commit', said)
        self.assertFalse((self.root / '.git/hooks/pre-commit').exists())

    def commit_in(self, tree, message):
        git(tree, 'commit', '-q', '--allow-empty', '-m', message)
        return git(tree, 'rev-parse', 'HEAD').stdout.strip()


if __name__ == '__main__':
    unittest.main()
