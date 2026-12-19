#!/usr/bin/env python3
"""exit_live.py's private Lisp tree: an overlay of the real one."""
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import exit_live  # noqa: E402


class Overlay(unittest.TestCase):
    def test_changes_replace_or_drop_files_and_link_the_rest(self):
        with tempfile.TemporaryDirectory() as tmp:
            source, target = Path(tmp) / 'source', Path(tmp) / 'target'
            for relative in ('a/b/keep.el', 'a/b/gone.el', 'a/b/broken.el', 'a/other.el', 'c/d.el', 'top.json'):
                (source / relative).parent.mkdir(parents=True, exist_ok=True)
                (source / relative).write_text(relative)
            exit_live.overlay(source, target, {Path('a/b/gone.el'): None, Path('a/b/broken.el'): 'new'})
            self.assertEqual([p.is_symlink() for p in (target / 'a', target / 'a/b')], [False, False])
            self.assertEqual([p.is_symlink() for p in (target / 'c', target / 'top.json', target / 'a/other.el',
                                                         target / 'a/b/keep.el')], [True] * 4)
            self.assertFalse((target / 'a/b/gone.el').exists())
            self.assertEqual((target / 'a/b/broken.el').read_text(), 'new')
            self.assertEqual((source / 'a/b/broken.el').read_text(), 'a/b/broken.el')


if __name__ == '__main__':
    unittest.main()
