"""Prune only the landed checkout and branch seen at inspection."""
from contextlib import chdir, redirect_stderr, redirect_stdout
from io import StringIO
import os
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest
from unittest.mock import patch

TOOL = Path(__file__).resolve().parents[1] / 'worktree-prune'


class WorktreePruneTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        home = Path(tmp.name).resolve()
        self.enterContext(patch.dict(os.environ, GIT_CONFIG_GLOBAL=os.devnull,
                                     GIT_CONFIG_NOSYSTEM='1'))
        self.enterContext(chdir(home))
        self.git('init', '-q', '-b', 'beta', 'main')
        self.enterContext(chdir('main'))
        self.git('config', 'user.name', 'Fixture')
        self.git('config', 'user.email', 'fixture@example.invalid')
        self.git('commit', '-qm', 'Landed', '--allow-empty')
        self.landed = self.git('rev-parse', 'HEAD')
        self.worker = home / 'finished'
        self.git('worktree', 'add', '-qb', 'worker', str(self.worker))
        self.prune = runpy.run_path(str(TOOL))['main']

    def git(self, *args):
        return subprocess.check_output(['git', *args], text=True).strip()

    def run_prune(self, *args):
        self.err = StringIO()
        with redirect_stdout(StringIO()), redirect_stderr(self.err):
            return self.prune(list(args))

    def after_git(self, command, action):
        git = self.prune.__globals__['git']

        def interleave(*args, **kwargs):
            result = git(*args, **kwargs)
            if args[:len(command)] == command:
                action()
            return result
        self.prune.__globals__['git'] = interleave

    def test_apply_removes_only_the_selected_clean_landed_checkout(self):
        other = self.worker.with_name('finished-too')
        self.git('worktree', 'add', '-q', '--detach', str(other))
        self.assertEqual(self.run_prune(str(self.worker)), 0)
        self.assertTrue(self.worker.is_dir())
        self.assertEqual(self.run_prune('--apply', str(self.worker)), 0)
        self.assertFalse(self.worker.exists())
        self.assertFalse(self.git('branch', '--list', 'worker'))
        self.assertTrue(other.is_dir())
        self.assertEqual(self.git('rev-parse', 'beta'), self.landed)

    def test_dirty_locked_and_unmerged_worktrees_stay(self):
        (self.worker / 'mine').touch()
        self.assertEqual(self.run_prune('--apply'), 0)
        self.assertTrue((self.worker / 'mine').is_file())
        (self.worker / 'mine').unlink()
        self.git('worktree', 'lock', str(self.worker))
        self.assertEqual(self.run_prune('--apply'), 0)
        self.git('worktree', 'unlock', str(self.worker))
        self.git('-C', str(self.worker), 'commit', '-qm', 'New', '--allow-empty')
        self.assertEqual(self.run_prune('--apply'), 0)
        self.assertTrue(self.worker.is_dir())

    def test_an_unfinished_merge_with_no_file_changes_stays(self):
        new = self.git('commit-tree', 'HEAD^{tree}', '-p', 'HEAD', '-m', 'Merge me')
        self.git('-C', str(self.worker), 'merge', '-q', '--no-ff', '--no-commit', new)
        self.assertEqual(self.git('-C', str(self.worker), 'status', '--porcelain'), '')
        self.assertEqual(self.run_prune('--apply'), 0)
        self.assertTrue(self.worker.is_dir())
        self.assertEqual(self.git('-C', str(self.worker), 'rev-parse', 'MERGE_HEAD'), new)

    def test_a_commit_between_inspection_and_removal_keeps_its_checkout(self):
        def commit():
            self.git('-C', str(self.worker), 'commit', '-qm', 'New', '--allow-empty')
        self.after_git(('status',), commit)
        self.assertNotEqual(self.run_prune('--apply'), 0)
        self.assertTrue(self.worker.is_dir())
        self.assertNotEqual(self.git('rev-parse', 'worker'), self.landed)

    def test_a_branch_advanced_after_removal_keeps_its_new_tip(self):
        new = self.git('commit-tree', 'HEAD^{tree}', '-p', 'HEAD', '-m', 'New')
        self.after_git(('worktree', 'remove'),
                       lambda: self.git('update-ref', 'refs/heads/worker', new, self.landed))
        self.assertNotEqual(self.run_prune('--apply'), 0)
        self.assertFalse(self.worker.exists())
        self.assertEqual(self.git('rev-parse', 'worker'), new)
        self.assertIn('worker', self.err.getvalue())

    def test_a_branch_checked_out_elsewhere_after_removal_stays(self):
        other = self.worker.with_name('active')
        self.after_git(('worktree', 'remove'),
                       lambda: self.git('worktree', 'add', '-q', str(other), 'worker'))
        self.assertNotEqual(self.run_prune('--apply'), 0)
        self.assertEqual(self.git('-C', str(other), 'rev-parse', 'HEAD'), self.landed)
