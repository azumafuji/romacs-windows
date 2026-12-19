"""tools/lisp-loaddefs finds our libraries by name, wherever lisp/ keeps them."""
import importlib.machinery
import importlib.util
import re
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
_loader = importlib.machinery.SourceFileLoader('lisp_loaddefs', str(ROOT / 'tools/lisp-loaddefs'))
ld = importlib.util.module_from_spec(importlib.util.spec_from_loader('lisp_loaddefs', _loader))
_loader.exec_module(ld)

LOADUP = '''(load "emacs-lisp/byte-run")
(load "subr")
(load "international/charprop.el")
(load "language/greek")
(load "site-load" t)
(if (featurep 'x)
    (load "term/x-win"))
  (load "indented")
'''
TREE = {'byte-run': 'lisp/elisp/byte-run.el', 'subr': 'lisp/elisp/subr.el',
        'charprop': 'lisp/international/tables/charprop.el', 'greek': 'lisp/international/locales/greek.el',
        'loadup': 'lisp/session/loadup.el', 'loaddefs-gen': 'lisp/elisp/tools/loaddefs-gen.el',
        'loaddefs': 'lisp/session/loaddefs.el', 'theme-loaddefs': 'lisp/ui/themes/theme-loaddefs.el'}


def library(tree):
    """lisp_layout.library over TREE, library name -> path from the root."""
    def find(_root, name):
        if name not in tree:
            raise LookupError(f'no library {name}')
        return tree[name]
    return find


def finder(tree):
    """A tree's FIND for ld.excluded: a library's file under /r."""
    return lambda name: Path('/r') / library(tree)(None, name)


class Generation(unittest.TestCase):
    def test_preloaded_libraries_are_read_as_gnus_build_reads_them(self):
        self.assertEqual(ld.preloaded(LOADUP), ['byte-run', 'subr', 'charprop', 'greek'],
                         'line-start loads by library name; site- files and nested loads are not preloads')

    def test_excluded_files_are_found_by_name(self):
        self.assertEqual([str(p) for p in ld.excluded(LOADUP, finder(TREE))],
                         ['/r/lisp/elisp/byte-run.el', '/r/lisp/elisp/subr.el',
                          '/r/lisp/international/tables/charprop.el', '/r/lisp/international/locales/greek.el'],
                         'no ldefs-boot.el, none left out')
        boot = finder({**TREE, 'ldefs-boot': 'lisp/session/ldefs-boot.el'})
        self.assertEqual(str(ld.excluded(LOADUP, boot)[-1]), '/r/lisp/session/ldefs-boot.el')
        with self.assertRaisesRegex(LookupError, 'no library greek'):
            ld.excluded(LOADUP, finder({k: v for k, v in TREE.items() if k != 'greek'}))

    def test_the_binary_loads_our_generator_and_writes_where_the_tree_keeps_loaddefs(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / 'lisp/session').mkdir(parents=True)
            (root / TREE['loadup']).write_text(LOADUP)
            with mock.patch.object(ld.lisp_layout, 'library', library(TREE), create=True), \
                    mock.patch.object(ld.lisp_layout, 'load_path', lambda r: [r / 'lisp', r / 'lisp/elisp']), \
                    mock.patch.object(ld.lisp_layout, 'loaddefs_directories', lambda r: [r / 'lisp/elisp']), \
                    mock.patch.object(ld.lisp_layout, 'scanned_files', lambda r: [r / 'lisp/session/romacs-x.el']):
                lisp = ld.source(root)
                with mock.patch.object(ld.lisp_layout, 'library', library({}), create=True), \
                        self.assertRaisesRegex(SystemExit, 'lisp-loaddefs: no library loadup'):
                    ld.source(root)
        self.assertIn(f'(append load-path (list "{root}/lisp" "{root}/lisp/elisp" "{root}/etc/themes/"))', lisp)
        self.assertIn(f'(load "{root}/lisp/elisp/tools/loaddefs-gen.el" nil t t)', lisp)
        self.assertIn(f'(loaddefs-generate (list "{root}/lisp/elisp") "{root}/lisp/session/loaddefs.el" '
                      f'(list "{root}/lisp/elisp/byte-run.el"', lisp)
        self.assertIn(f'"{root}/lisp/session/romacs-x.el") nil t t)', lisp)
        self.assertIn(f'(loaddefs-generate "{root}/etc/themes/" "{root}/lisp/ui/themes/theme-loaddefs.el" nil nil nil t)',
                      lisp)
        for gone in ("(require 'loaddefs-gen)", 'excluded-files', 'expand-file-name "loaddefs.el"', 'subdirs'):
            self.assertNotIn(gone, lisp, "our files by name, never GNU's or a path relative to lisp/")


class Tree(unittest.TestCase):
    def test_each_loaddefs_file_a_source_names_exists_where_it_points(self):
        """loaddefs-generate writes a `generated-autoload-file' relative to the source naming it,
        so a library moved away from its loaddefs file would make a second one of the same name."""
        named = re.compile(r'^;+\s*generated-autoload-file:\s*"([^"]+)"', re.M)
        for source in sorted((ROOT / 'lisp').rglob('*.el')):
            for target in named.findall(source.read_text(errors='replace')):
                with self.subTest(source=source.relative_to(ROOT).as_posix()):
                    self.assertTrue((source.parent / target).is_file(),
                                    f'{target} does not exist relative to it; name the existing one from here')

    def test_generated_lists_tracked_files_the_tool_does_not_make(self):
        listed = [line for line in (ROOT / 'lisp/GENERATED').read_text().splitlines()
                  if line and not line.startswith('#')]
        tracked = set(subprocess.run(['git', 'ls-files', '-z', '--', 'lisp'], cwd=ROOT, check=True,
                                     capture_output=True, text=True).stdout.split('\0'))
        self.assertEqual([name for name in listed if name not in tracked], [], 'listed, not tracked')
        self.assertEqual([name for name in listed if name.endswith('loaddefs.el')], [], 'tools/lisp-loaddefs makes these')
        self.assertEqual(len(listed), len(set(listed)))


if __name__ == '__main__':
    unittest.main()
