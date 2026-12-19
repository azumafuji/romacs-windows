import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'lib'))
import lisp_upstream as up

LOG = '\0'.join([
    'commit aaa\x1f2026-11-01\x1fFix a thing', 'M', 'lisp/files.el', 'M', 'src/fileio.c', 'M', 'etc/NEWS',
    '\ncommit bbb\x1f2026-11-02\x1fNew library', 'A', 'lisp/net/new.el', 'M', 'lisp/ldefs-boot.el',
    '\ncommit ccc\x1f2026-11-03\x1fTouch what we dropped', 'M', 'lisp/play/tetris.el', 'M', 'lisp/ChangeLog.4',
    '\ncommit ddd\x1f2026-11-04\x1fInput methods', 'M', 'lisp/leim/quail/greek.el', 'M', 'lisp/language/greek.el',
    '\ncommit eee\x1f2026-11-05\x1fEDE', 'M', 'lisp/cedet/ede/files.el', 'M', 'lisp/term/pgtk-win.el',
    ''])
# What our `load' finds by each name: files.el, both greeks and pgtk-win live where their job is,
# not at GNU's paths.
OURS = {'files': 'lisp/files/files.el', 'greek': 'lisp/international/locales/greek.el',
        'quail/greek': 'lisp/international/quail/greek.el', 'pgtk-win': 'lisp/ui/platform/pgtk-win.el'}


def locate(path):
    return OURS.get(up.gnu_load_name(path))


class Digest(unittest.TestCase):
    def commits(self):
        return up.classify(up.parse_log(LOG), locate)

    def test_files_are_ours_absent_or_new_and_others_mark_the_commit(self):
        a, b, c, _, _ = self.commits()
        self.assertEqual([(f['path'], f['ours']) for f in a['files']], [('lisp/files.el', 'ours')])
        self.assertEqual(a['also'], ['etc/NEWS', 'src'])
        self.assertEqual([(f['path'], f['ours']) for f in b['files']], [('lisp/net/new.el', 'new')],
                         'ldefs-boot.el is generated; not a port')
        self.assertEqual(b['also'], [])
        self.assertEqual([f['path'] for f in c['files']], ['lisp/play/tetris.el'], 'ChangeLogs are left out')

    def test_a_moved_library_is_ours_at_its_own_path(self):
        a, _, c, d, e = self.commits()
        self.assertEqual(a['files'][0]['local'], 'lisp/files/files.el', 'resolved by name, not by GNU path')
        self.assertIsNone(c['files'][0]['local'])
        self.assertEqual([(f['path'], f['local']) for f in d['files']],
                         [('lisp/leim/quail/greek.el', 'lisp/international/quail/greek.el'),
                          ('lisp/language/greek.el', 'lisp/international/locales/greek.el')],
                         'a quail table and the language library of one name stay apart')
        self.assertEqual([(f['path'], f['local']) for f in e['files']],
                         [('lisp/cedet/ede/files.el', None), ('lisp/term/pgtk-win.el', 'lisp/ui/platform/pgtk-win.el')],
                         'ede/files is not our files; term/ is no namespace of ours')

    def test_select_by_glob_and_ours_only(self):
        commits = self.commits()
        self.assertEqual([c['commit'] for c in up.select(commits, ours_only=True)], ['aaa', 'bbb', 'ddd', 'eee'])
        self.assertEqual([c['commit'] for c in up.select(commits, path='lisp/net/*')], ['bbb'])
        self.assertEqual([c['commit'] for c in up.select(commits)], ['aaa', 'bbb', 'ccc', 'ddd', 'eee'])


class Names(unittest.TestCase):
    def test_gnu_load_names_keep_only_cedet_and_leim_subdirectories(self):
        for path, name in (('lisp/subr.el', 'subr'), ('lisp/progmodes/python.el', 'python'),
                           ('lisp/leim/quail/hangul.el', 'quail/hangul'), ('lisp/leim/leim-list.el', 'leim-list'),
                           ('lisp/cedet/ede.el', 'ede'), ('lisp/cedet/ede/files.el', 'ede/files'),
                           ('lisp/cedet/semantic/bovine/c.el', 'semantic/bovine/c'),
                           ('lisp/term/pgtk-win.el', 'pgtk-win'), ('lisp/net/tramp.el', 'tramp')):
            self.assertEqual(up.gnu_load_name(path), name, path)


class Destination(unittest.TestCase):
    def test_a_library_we_have_needs_no_destination(self):
        self.assertEqual(up.destination('lisp/files.el', 'lisp/files/files.el', None, False), 'lisp/files/files.el')
        self.assertEqual(up.destination('lisp/files.el', 'lisp/files/files.el', 'lisp/files/files.el', True),
                         'lisp/files/files.el')
        with self.assertRaisesRegex(ValueError, 'is our lisp/files/files.el; drop --to'):
            up.destination('lisp/files.el', 'lisp/files/files.el', 'lisp/network/files.el', True)

    def test_a_missing_or_ambiguous_library_needs_a_file_load_finds_by_its_name(self):
        with self.assertRaisesRegex(ValueError, r'lisp/net/new.el: no library new; name our file with --to'):
            up.destination('lisp/net/new.el', None, None, False)
        with self.assertRaisesRegex(ValueError, 'library new: ambiguous'):
            up.destination('lisp/net/new.el', None, None, False, why='library new: ambiguous')
        self.assertEqual(up.destination('lisp/net/new.el', None, 'lisp/network/new.el', True), 'lisp/network/new.el')
        with self.assertRaisesRegex(ValueError, 'load would not find it as new'):
            up.destination('lisp/net/new.el', None, 'lisp/network/extra/new.el', False)
        self.assertEqual(up.destination('lisp/leim/quail/x.el', None, 'lisp/international/quail/x.el', True),
                         'lisp/international/quail/x.el')


if __name__ == '__main__':
    unittest.main()
