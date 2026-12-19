#!/usr/bin/env python3
"""tools/lib/gap_callers.py: what an unguarded call to a missing DEFUN is,
how the gaps' files are named, and how their `called:` lines are held to the tree."""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'lib'))
import gap_callers as gc  # noqa: E402

NAMES = {'gone', 'other'}
FIXTURES = Path(__file__).resolve().parents[2] / 'crates/romacs-vm/tests/fixtures'


def sites(text):
    """(name, caller) of each unguarded call in TEXT."""
    return [(c.name, c.caller) for c in gc.calls('lisp/x.el', text, NAMES)]


class CallsTest(unittest.TestCase):
    def test_a_call_and_a_function_quote_count_with_their_definition(self):
        text = "(defun f () (gone 1))\n(mapc #'gone l)\n(mapc (function other) l)\n"
        self.assertEqual(sites(text), [('gone', 'f'), ('gone', 'top-level'), ('other', 'top-level')])

    def test_data_binding_names_and_arglists_are_no_calls(self):
        text = "(defun f (gone) (let ((gone 1)) '(gone) (cl-flet ((gone () 1)) (cond (gone 2)))))"
        self.assertEqual(sites(text), [])

    def test_a_test_that_proves_the_name_guards_what_it_decides(self):
        text = """(defun f ()
  (when (fboundp 'gone) (setq x 1) (gone))
  (and (functionp #'gone) (gone))
  (when (fboundp (quote gone)) (gone))
  (when (and x (fboundp 'gone)) (gone))
  (if (not (fboundp 'gone)) nil (gone))
  (unless (not (fboundp 'gone)) (gone))
  (cond ((not (fboundp 'gone)) nil) ((gone))))"""
        self.assertEqual(sites(text), [])

    def test_a_test_guards_neither_another_name_nor_its_other_branch(self):
        text = "(defun f () (if (fboundp 'other) (gone) (other)) (unless (fboundp 'gone) (gone)))"
        self.assertEqual(sites(text), [('gone', 'f'), ('other', 'f'), ('gone', 'f')])

    def test_or_and_unmodelled_tests_prove_nothing(self):
        text = """(defun f ()
  (when (or t (fboundp 'gone)) (gone))
  (if (and x (not (fboundp 'gone))) nil (gone))
  (when (my-pred (fboundp 'gone)) (gone)))"""
        self.assertEqual(sites(text), [('gone', 'f')] * 3)

    def test_a_test_that_may_change_something_drops_what_earlier_tests_proved(self):
        text = """(defun f ()
  (when (and (fboundp 'gone) (fmakunbound 'gone)) (gone))
  (and (fboundp 'gone) (fmakunbound 'gone) (gone))
  (when (and (fboundp 'gone) (eq window-system 'pgtk) (memq x '(a b))) (gone)))"""
        self.assertEqual(sites(text), [('gone', 'f')] * 2)

    def test_a_test_that_may_change_something_drops_an_enclosing_proof(self):
        text = """(defun f ()
  (and (fboundp 'gone) (and (fmakunbound 'gone) (gone)))
  (cond ((not (fboundp 'gone)) nil) ((fmakunbound 'gone) (gone)))
  (when (fboundp 'gone) (when (fmakunbound 'gone) (gone)))
  (when (fboundp 'gone) (when (eq x 1) (setq y 2)) (if (stringp x) (gone) (gone))))"""
        self.assertEqual(sites(text), [('gone', 'f')] * 3)

    def test_a_form_that_may_change_something_drops_the_proof_for_the_forms_after_it(self):
        text = """(defun f ()
  (when (fboundp 'gone) (when (fmakunbound 'gone) nil) (gone))
  (when (fboundp 'gone) (fmakunbound 'gone) (gone))
  (when (fboundp 'gone) (let ((x (fmakunbound 'gone))) (gone)))
  (if (not (fboundp 'gone)) nil (setq x 1) (unknown) (gone))
  (cond ((fboundp 'gone) (unknown) (gone)))
  (when (fboundp 'gone) (gone) (gone))
  (when (fboundp 'gone) (setq x (fmakunbound 'gone)) (gone))
  (when (fboundp 'gone) (if (list (fmakunbound 'gone)) nil) (gone)))"""
        self.assertEqual(sites(text), [('gone', 'f')] * 8)

    def test_reading_setting_and_building_keep_the_proof(self):
        text = """(defun f ()
  (when (fboundp 'gone) (setq x (list 1 (length l))) (list (lambda (y) (unknown)) (gone)))
  (when (fboundp 'gone) (progn (setq x (cons 1 (append l nil)))) (let ((y (car l))) (gone))))"""
        self.assertEqual(sites(text), [])

    def test_a_guard_s_evaluated_argument_is_code(self):
        self.assertEqual(sites("(defun f () (when (fboundp (gone)) 1))"), [('gone', 'f')])

    def test_a_cond_clause_test_guards_its_body_only(self):
        text = "(defun f () (cond ((fboundp 'gone) (gone)) (t (gone))))"
        self.assertEqual(sites(text), [('gone', 'f')])

    def test_a_backquoted_template_is_data_outside_its_unquotes(self):
        text = "(defun f (v) (list `(gone ,v) `(x ,(gone)) `(a `(b ,(gone))) `(c ,@(other))))"
        self.assertEqual(sites(text), [('gone', 'f'), ('other', 'f')])

    def test_a_method_s_qualifiers_and_arglist_are_no_calls(self):
        text = """(cl-defmethod m :around (gone) 1)
(cl-defmethod m :extra "x" :before ((gone integer)) (other))"""
        self.assertEqual(sites(text), [('other', 'm')])

    def test_an_escaped_name_is_the_name_the_reader_makes(self):
        self.assertEqual(sites("(defun f () (gon\\e) #'oth\\er)"), [('gone', 'f'), ('other', 'f')])


class TreeTest(unittest.TestCase):
    def test_the_quick_filter_keeps_blank_and_escaped_spellings(self):
        with tempfile.TemporaryDirectory() as root:
            subprocess.run(['git', 'init', '-q', root], check=True)
            (Path(root) / 'lisp').mkdir()
            (Path(root) / 'lisp/a.el').write_text('(defun f ()\n  (\n   gone))\n')
            (Path(root) / 'lisp/b.el').write_text('(defun g () (oth\\er))\n')
            (Path(root) / 'lisp/c.el').write_text('(defun h () (gonex))\n')
            (Path(root) / 'lisp/d.el').write_text('(defun i () (; comment\ngone))\n')
            (Path(root) / 'lisp/e.el').write_text("(mapc (function ; comment\n gone) l)\n")
            (Path(root) / 'lisp/f.el').write_text("(mapc (functio\\n gone) l)\n")
            found, errors = gc.tree_calls(root, NAMES)
        self.assertEqual(errors, [])
        self.assertEqual(sorted((c.file, c.name) for c in found),
                         [('lisp/a.el', 'gone'), ('lisp/b.el', 'other'), ('lisp/d.el', 'gone'),
                          ('lisp/e.el', 'gone'), ('lisp/f.el', 'gone')])


class FileNameTest(unittest.TestCase):
    def test_a_file_name_escapes_what_windows_forbids_and_the_escape(self):
        named = [gc.gap_file(name) for name in ('lcms-jab->jch', '%', '/=', 'let*', 'a<b:c"d\\e|f?g', 'comp--#$')]
        self.assertEqual(named, ['lcms-jab-%3Ejch', '%25', '%2F=', 'let%2A', 'a%3Cb%3Ac%22d%5Ce%7Cf%3Fg', 'comp--#$'])

    def test_every_gnu_name_has_a_file_of_its_own_and_comes_back_from_it(self):
        for fixture, key in (('gnu_defun_arity.json', 'arity'), ('gnu_defvars.json', 'defvars')):
            names = list(json.loads((FIXTURES / fixture).read_text())[key])
            files = [gc.gap_file(name) for name in names]
            self.assertTrue(names)
            self.assertEqual([gc.unquote(file) for file in files], names)
            self.assertEqual(len({file.lower() for file in files}), len(names), 'two names share a file')

    def test_a_gap_is_known_by_its_symbol_not_its_file(self):
        with tempfile.TemporaryDirectory() as root:
            (Path(root) / gc.GAPS).mkdir(parents=True)
            (Path(root) / gc.GAPS / 'lcms-jab-%3Ejch').write_text('not linked\ncalled: lisp/x.el f\nstray\n')
            known = gc.gaps(root)
        self.assertEqual(known, {'lcms-jab->jch': gc.Gap('not linked', {('lisp/x.el', 'f')}, [(3, 'stray')])})
        found = gc.calls('lisp/y.el', "(defun g () (lcms-jab->jch c))", set(known))
        unlisted, malformed, stale = gc.problems(found, known)
        self.assertIn('g calls lcms-jab->jch, which Romacs lacks', unlisted)
        self.assertIn('to ledger/defun-gaps/lcms-jab-%3Ejch', unlisted)
        self.assertTrue(malformed.startswith('ledger/defun-gaps/lcms-jab-%3Ejch:3: '), malformed)
        self.assertTrue(stale.startswith('ledger/defun-gaps/lcms-jab-%3Ejch: lists lisp/x.el f'), stale)

    def test_a_file_not_named_as_its_gap_is_refused_with_its_fix(self):
        for file, right in (('hell%6F', 'hello'), ('a%2Db', 'a-b'),  # an escape nothing needs
                            ('a%3eb', 'a%3Eb'), ('a%5cb', 'a%5Cb'),  # lower case
                            ('a%', 'a%25'), ('a%3', 'a%253'), ('a%ZZ', 'a%25ZZ'), ('%%3E', '%25%3E'),  # malformed
                            ('a>b', 'a%3Eb')):
            why = gc.misnamed(file) or ''
            self.assertTrue(why.startswith(f'ledger/defun-gaps/{file}: the file of the gap '), (file, why))
            self.assertIn(f'; fix: rename it {right}, ', why)
            self.assertIsNone(gc.misnamed(right))

    def test_a_percent_sequence_in_a_symbol_is_not_an_escape(self):
        self.assertEqual(gc.gap_file('foo%3Ebar'), 'foo%253Ebar')
        self.assertEqual([gc.unquote(file) for file in ('foo%253Ebar', 'foo%3Ebar')], ['foo%3Ebar', 'foo>bar'])
        self.assertEqual([gc.misnamed(file) for file in ('foo%253Ebar', 'foo%3Ebar')], [None, None])

    def test_two_files_never_hold_one_gap(self):
        for files in (('hello', 'hell%6F'), ('%', '%25'), ('h%65llo', 'hell%6F')):
            self.assertEqual(len(set(map(gc.unquote, files))), 1, files)
            with tempfile.TemporaryDirectory() as root:
                (Path(root) / gc.GAPS).mkdir(parents=True)
                for file in files:
                    (Path(root) / gc.GAPS / file).write_text('pending\n')
                with self.assertRaises(ValueError) as refused:
                    gc.gaps(root)
            self.assertEqual(str(refused.exception).splitlines(), [why for why in map(gc.misnamed, sorted(files)) if why])


class ProblemsTest(unittest.TestCase):
    def known(self, *called, malformed=()):
        return {'gone': gc.Gap('pending', set(called), list(malformed)), 'other': gc.Gap('platform', set(), [])}

    def test_a_listed_call_passes(self):
        found = [gc.Call('gone', 'lisp/x.el', 'f', 3), gc.Call('gone', 'lisp/x.el', 'f', 9)]
        self.assertEqual(gc.problems(found, self.known(('lisp/x.el', 'f'))), [])

    def test_an_unlisted_call_fails_with_its_fix(self):
        (line,) = gc.problems([gc.Call('gone', 'lisp/x.el', 'f', 3)], self.known())
        self.assertTrue(line.startswith('lisp/x.el:3: f calls gone, which Romacs lacks (pending)'), line)
        self.assertIn('`called: lisp/x.el f` to ledger/defun-gaps/gone', line)

    def test_a_listed_call_that_is_gone_fails(self):
        (line,) = gc.problems([], self.known(('lisp/x.el', 'f')))
        self.assertTrue(line.startswith('ledger/defun-gaps/gone: lists lisp/x.el f, which no longer calls'), line)

    def test_a_fragment_is_its_reason_then_its_calls(self):
        gap = gc.fragment('platform: X11 only\ncalled: lisp/x.el f\ncalled: lisp/y.el g\n')
        self.assertEqual(gap, gc.Gap('platform: X11 only', {('lisp/x.el', 'f'), ('lisp/y.el', 'g')}, []))

    def test_a_malformed_line_is_named_with_its_place(self):
        gap = gc.fragment('pending\ncalled: lisp/x.el\ncalled: lisp/x.el f g\ncalled:  f\nstray\n'
                          'called: lisp/x.el f\tg\ncalled: lisp/x.el\tf\ncalled: lisp/x.el  f\n')
        self.assertEqual([n for n, _ in gap.malformed], [2, 3, 4, 5, 6, 7, 8])
        lines = gc.problems([], {'gone': gap})
        self.assertTrue(lines[0].startswith("ledger/defun-gaps/gone:2: 'called: lisp/x.el' is no "
                                            "`called: FILE FUNCTION`"), lines[0])


class MovedRecordsTest(unittest.TestCase):
    """A record names a library: read where the tree keeps it now, never anywhere looser."""

    def tree(self, root):
        lisp = Path(root) / 'lisp'
        for name in ('net', 'system', 'text', 'international/quail'):
            (lisp / name).mkdir(parents=True, exist_ok=True)
        (lisp / 'bundled.json').write_text('{"directories": ["net", "system", "text", "international"], '
                                           '"packages": "packages", "off_path": ["vm"], "runtime": []}')
        (lisp / 'system/thread.el').write_text('(defun thread-list--get-status () (gone))\n')
        (lisp / 'net/twice.el').write_text('(defun a () (gone))\n')
        (lisp / 'text/twice.el').write_text('(defun a () (gone))\n')
        (lisp / 'international/quail/thai.el').write_text('(defun q () (gone))\n')
        gaps = Path(root) / gc.GAPS
        gaps.mkdir(parents=True)
        (gaps / 'gone').write_text('pending\ncalled: lisp/thread.el thread-list--get-status\n'
                                   'called: lisp/leim/quail/thai.el q\ncalled: lisp/twice.el a\n'
                                   'called: lisp/deleted.el f\n')
        return gc.gaps(root)['gone']

    def test_a_moved_library_is_read_at_its_new_place(self):
        with tempfile.TemporaryDirectory() as root:
            gap = self.tree(root)
            self.assertIn(('lisp/system/thread.el', 'thread-list--get-status'), gap.called)
            self.assertIn(('lisp/international/quail/thai.el', 'q'), gap.called)
            self.assertEqual(gap.recorded['lisp/system/thread.el'], 'lisp/thread.el')

    def test_a_gone_or_ambiguous_record_stays_as_written_and_fails(self):
        with tempfile.TemporaryDirectory() as root:
            gap = self.tree(root)
            self.assertIn(('lisp/deleted.el', 'f'), gap.called)
            self.assertIn(('lisp/twice.el', 'a'), gap.called)
            found = [gc.Call('gone', 'lisp/system/thread.el', 'thread-list--get-status', 1),
                     gc.Call('gone', 'lisp/international/quail/thai.el', 'q', 1)]
            wrong = gc.problems(found, {'gone': gap})
            self.assertEqual(sorted(line.split(', which')[0] for line in wrong),
                             ['ledger/defun-gaps/gone: lists lisp/deleted.el f', 'ledger/defun-gaps/gone: lists lisp/twice.el a'])

    def test_a_moved_record_whose_call_is_gone_names_the_line_it_wrote(self):
        with tempfile.TemporaryDirectory() as root:
            gap = self.tree(root)
            wrong = gc.problems([], {'gone': gap})
            self.assertIn('ledger/defun-gaps/gone: lists lisp/thread.el thread-list--get-status, which no longer calls',
                          '\n'.join(wrong))


if __name__ == '__main__':
    unittest.main()
