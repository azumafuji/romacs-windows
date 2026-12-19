#!/usr/bin/env python3
"""tools/lib/impact.py: a change selects the tests and harnesses it can reach,
and everything when it cannot be mapped."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools/lib'))
import ert_index  # noqa: E402
import impact  # noqa: E402


def workspace(root):
    """A workspace like the repository's, small: romacs-vm, romacs-vm-gui on it,
    and romacs-display-runtime; romacs-vm's tests, one folded through a
    support file, romacs-vm-gui's harness and a fixture a test names."""
    files = {
        'Cargo.toml': '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n',
        'crates/romacs-vm/Cargo.toml': '[package]\nname = "romacs-vm"\nversion = "0.0.0"\nedition = "2021"\n',
        'crates/romacs-vm/src/lib.rs': '',
        'crates/romacs-vm/src/gc.rs': '',
        'crates/romacs-vm/tests/all/standalone.txt': 'plain: runs in a child process\n',
        'crates/romacs-vm/tests/quit_async.rs': '',
        'crates/romacs-vm/tests/pane_header.rs': '#[path = "support/gui_probe.rs"]\nmod gui_probe;\n',
        'crates/romacs-vm/tests/support/gui_probe.rs': '#[path = "gnu_lisp.rs"]\nmod gnu_lisp;\n',
        'crates/romacs-vm/tests/support/gnu_lisp.rs': 'fn f() { root.join("lisp/session/x.el"); }\n',
        'crates/romacs-vm/tests/plain.rs': '',
        'crates/romacs-vm/tests/support/pinned_gnu.rs': '',
        'crates/romacs-vm/tests/filelock.rs': 'include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/pinned_gnu.rs"));\n',
        'crates/romacs-vm/tests/support/orphan.rs': '',
        'crates/romacs-vm-gui/Cargo.toml': '[package]\nname = "romacs-vm-gui"\nversion = "0.0.0"\nedition = "2021"\n'
                                           '[dependencies]\nromacs-vm = { path = "../romacs-vm" }\n'
                                           'romacs-display-runtime = { path = "../romacs-display-runtime" }\n',
        'crates/romacs-vm-gui/src/main.rs': 'fn main() {}\n',
        'crates/romacs-vm-gui/tests/all/standalone.txt': '',
        'crates/romacs-vm-test-build/Cargo.toml': '[package]\nname = "romacs-vm-test-build"\nversion = "0.0.0"\n'
                                                '[lib]\nproc-macro = true\n',
        'crates/romacs-vm-test-build/src/lib.rs': 'const LIST: &str = "standalone.txt";\n',
        'crates/romacs-vm-gui-test-build/Cargo.toml': '[package]\nname = "romacs-vm-gui-test-build"\nversion = "0.0.0"\n'
                                                    '[lib]\nproc-macro = true\n',
        'crates/romacs-vm-gui-test-build/src/lib.rs': '//! Reads the standalone.txt list.\n',
        'crates/romacs-vm-gui/tests/scaling.rs': 'const H: &str = "harness/scaling_live.py";\n',
        'crates/romacs-vm-gui/tests/fixtures/sample.el': '',
        'crates/romacs-vm-gui/tests/samples.rs': 'const F: &str = "tests/fixtures/sample.el";\n',
        'crates/romacs-vm-gui/tests/lisp_tree_compiles.rs': 'const K: &str = include_str!("lisp_tree_compile_failures.txt");\n',
        'crates/romacs-vm-gui/tests/lisp_tree_compile_failures.txt': '',
        'crates/romacs-vm-gui/tests/compiled_lisp_install.rs': '',
        'crates/romacs-vm-gui/src/batch.rs': '',
        'crates/romacs-vm/src/world/store.rs': '',
        'crates/romacs-vm/src/world/store/keyed.rs': '',
        'crates/romacs-vm/src/compiled_lisp/tree.rs': '',
        'crates/romacs-vm/src/request_code.rs': '',
        'crates/romacs-vm/src/closure_key.rs': '',
        'crates/romacs-vm-gui/harness/live_oracle.py': '',
        'crates/romacs-vm-gui/harness/scaling_live.py': 'import live_oracle\n',
        'crates/romacs-vm-gui/harness/world_live.py': 'from live_oracle import stop\n',
        'crates/romacs-vm-gui/harness/display_stages_live.py': '',
        'crates/romacs-vm-gui/harness/render_stages_live.py': 'import display_stages_live\n',
        'crates/romacs-vm-gui/harness/agent_live.py': '',
        'crates/romacs-vm-gui/harness/exit_live.py': '',
        'crates/romacs-vm-gui/harness/startup_failed_live.py': 'import exit_live\n',
        'crates/romacs-display-runtime/Cargo.toml': '[package]\nname = "romacs-display-runtime"\nversion = "0.0.0"\nedition = "2021"\n',
        'crates/romacs-display-runtime/src/lib.rs': 'const FIXTURE: &str = "test/data";\n',
    }
    for name, text in files.items():
        (root / name).parent.mkdir(parents=True, exist_ok=True)
        (root / name).write_text(text)
    return impact.metadata_of(root)


class FocusERT(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.lisp = self.root / 'lisp'
        self.tests = self.root / 'test'
        self.cache = self.root / 'cache'
        self.lisp.mkdir()
        self.tests.mkdir()
        self.enterContext(patch.dict(os.environ, {'ROMACS_ERT_INDEX_CACHE': str(self.cache)}))

    def test_feature_alias_cycle_load_and_support(self):
        source = self.lisp / 'core.el'
        source.write_text("(provide 'alias)")
        (self.lisp / 'api.el').write_text("(require 'cycle) (require 'alias) (provide 'public)")
        (self.lisp / 'cycle.el').write_text("(require 'public)")
        helper = self.tests / 'helper.el'
        helper.write_text('(load "dir/api.el")')
        suite = self.tests / 'client-tests.el'
        suite.write_text("(require 'helper)")
        other = self.tests / 'other-tests.el'
        other.write_text("(require 'unrelated)")
        mapping = impact.ert_suites([source, helper, other], self.lisp, [self.tests], {suite, other}, transitive=True)
        self.assertEqual(mapping, {source: {suite}, helper: {suite}, other: {other}})

    def test_direct_uses_definitions_and_helpers_but_not_indirect_libraries(self):
        source = self.lisp / 'core.el'
        source.write_text("(defun answer () 42) (provide 'alias)")
        (self.lisp / 'api.el').write_text("(require 'alias)")
        (self.tests / 'helper.el').write_text("(require 'alias)")
        direct, via_helper, indirect = [self.tests / f'{name}.el' for name in ('one', 'two', 'three')]
        direct.write_text("(should (= (answer) 42))")
        via_helper.write_text("(require 'helper)")
        indirect.write_text("(require 'api)")
        suites = {direct, via_helper, indirect}
        self.assertEqual(impact.ert_suites([source], self.lisp, [self.tests], suites),
                         {source: {direct, via_helper}})

    def test_other_inputs_do_not_turn_on_transitive_selection(self):
        core = self.lisp / 'core.el'
        core.write_text("(provide 'core)")
        api = self.lisp / 'api.el'
        api.write_text("(require 'core) (provide 'api)")
        suite = self.tests / 'consumer-tests.el'
        suite.write_text("(require 'api) (ert-deftest consumer () t)")
        args = ([core, api], self.lisp, [self.tests])
        self.assertEqual(impact.ert_suites(*args), {core: set(), api: {suite}})
        self.assertEqual(impact.ert_suites(*args, transitive=True), {core: {suite}, api: {suite}})

    def test_unmatched_and_conventional_names(self):
        source = self.lisp / 'package-thing.el'
        source.touch()
        orphan = self.lisp / 'orphan.el'
        orphan.touch()
        suites = {self.tests / name for name in ('package-thing-tests.el', 'package-test-thing-more.el')}
        for suite in suites:
            suite.touch()
        self.assertEqual(impact.ert_suites([source, orphan], self.lisp, [self.tests], suites),
                         {source: suites, orphan: set()})

    def test_named_suites_with_the_same_basename_are_both_selected(self):
        source = self.lisp / 'widget.el'
        source.touch()
        files = {self.tests / folder / 'widget-tests.el' for folder in ('nested', 'other')}
        for suite in files:
            suite.parent.mkdir()
            suite.write_text(f'(ert-deftest {suite.parent.name} () t)')
        self.assertEqual(impact.ert_suites([source], self.lisp, [self.tests]), {source: files})

    def test_discovers_suites_when_suites_is_none(self):
        source = self.lisp / 'widget.el'
        source.write_text("(defun widget-go () 1)\n(provide 'widget)\n")
        real_suite = self.tests / 'real-tests.el'
        real_suite.write_text("(require 'widget)\n(ert-deftest widget-ok () (should (widget-go)))\n")
        fake_comment = self.tests / 'fake-comment.el'
        fake_comment.write_text("; (ert-deftest fake () t)\n(require 'widget)\n")
        fake_string = self.tests / 'fake-string.el'
        fake_string.write_text('(defconst doc "(ert-deftest fake () t)")\n(require \'widget)\n')
        fake_quote = self.tests / 'fake-quote.el'
        fake_quote.write_text("(defconst form '(ert-deftest fake () t))\n(require 'widget)\n")
        self.assertEqual(impact.ert_suites([source], self.lisp, [self.tests], None),
                         {source: {real_suite}})

    def test_references_flow_through_test_helpers(self):
        core = self.lisp / 'evil-core.el'
        core.write_text("(defun evil-change-state () t)\n(provide 'evil-core)\n")
        helper = self.tests / 'evil-test-helpers.el'
        helper.write_text("(require 'evil)\n(defun evil-test-buffer () (evil-change-state))\n(provide 'evil-test-helpers)\n")
        suite = self.tests / 'evil-editing-tests.el'
        suite.write_text("(require 'evil-test-helpers)\n(ert-deftest evil-edit () (evil-test-buffer))\n")
        unrelated = self.tests / 'other-tests.el'
        unrelated.write_text("(ert-deftest other () (should t))\n")
        self.assertEqual(impact.ert_suites([core], self.lisp, [self.tests], None),
                         {core: {suite}})

    def test_suite_to_suite_dependents_and_exported_helpers(self):
        base = self.tests / 'base-tests.el'
        base.write_text("(defun base-tests--fixture () 1)\n(ert-deftest base-one () (should t))\n(provide 'base-tests)\n")
        via_req = self.tests / 'via-req-tests.el'
        via_req.write_text("(require 'base-tests)\n(ert-deftest req-one () (should t))\n(provide 'via-req-tests)\n")
        downstream = self.tests / 'downstream-tests.el'
        downstream.write_text('(load "via-req-tests" nil t)\n(ert-deftest down-one () (should t))\n')
        via_helper = self.tests / 'via-helper-tests.el'
        via_helper.write_text("(ert-deftest helper-user () (should (= (base-tests--fixture) 1)))\n(provide 'via-helper-tests)\n")
        downstream_helper = self.tests / 'downstream-helper-tests.el'
        downstream_helper.write_text("(require 'via-helper-tests)\n(ert-deftest dh () (should t))\n")
        unrelated = self.tests / 'unrelated-tests.el'
        unrelated.write_text("(ert-deftest u () (should t))\n")
        self.assertEqual(impact.ert_suites([base], self.lisp, [self.tests], None),
                         {base: {base, via_req, downstream, via_helper, downstream_helper}})

    def test_avoids_false_definitions_and_prose_references(self):
        source = self.lisp / 'checker.el'
        source.write_text('\n'.join([
            "(defvar forward-only-var)",
            "(defconst forms '(defun t () nil))",
            "(defconst more (quote (defun quoted-fn () nil)))",
            "(defmacro tmpl (name) `(defun ,name () nil) `(defun backquoted-fn () nil))",
            ";; example: (defun comment-fn () nil)",
            '(defconst msg "bad (defvar string-var 1)")',
            "(evil-define-command nil () nil)",
            "(defvar values nil)",
            "(defun real-checker-fn () 1)",
        ]) + '\n')
        false_hit = self.tests / 'false-hit-tests.el'
        false_hit.write_text('\n'.join([
            ";; mentions values and comment-fn in comments",
            '(ert-deftest prose-only ()',
            '  "Checks values and string-var in docstring."',
            '  (should (list t nil \'quoted-fn \'backquoted-fn \'comment-fn \'string-var \'forward-only-var)))',
        ]) + '\n')
        code_values = self.tests / 'code-values-tests.el'
        code_values.write_text("(ert-deftest uses-values () (should (null values)))\n")
        real_hit = self.tests / 'real-hit-tests.el'
        real_hit.write_text("(ert-deftest uses-real () (should (= (real-checker-fn) 1)))\n")
        self.assertEqual(impact.ert_suites([source], self.lisp, [self.tests], None),
                         {source: {code_values, real_hit}})

    def test_pcase_patterns_are_not_calls_or_definitions(self):
        facts = ert_index.scan_source("""
          (elisp-scope-define-macro-analyzer (defun ert-deftest) nil)
          (pcase head
            ('quote (provide 'from-branch))
            ('cl-defstruct (let* ((x nil)) x))
            ('load "loaded")
            ('ert-deftest 'example))
          (require (quote (not-a-symbol)))
          (provide (quote real-feature))
        """)
        self.assertFalse(facts.is_suite)
        self.assertFalse(facts.definitions)
        self.assertFalse(facts.requires)
        self.assertEqual(facts.provides, {'real-feature', 'from-branch'})

    def test_commands_in_quoted_key_bindings_are_references(self):
        source = self.lisp / 'editor.el'
        source.write_text('(defun bind-me () nil)')
        suite = self.tests / 'keys-tests.el'
        suite.write_text("""(ert-deftest keys () (check-bindings '(("DEL" . bind-me))))""")
        self.assertEqual(impact.ert_suites([source], self.lisp, [self.tests]), {source: {suite}})

    def test_common_literal_loads(self):
        files = {name: self.lisp / f'{name}.el' for name in
                 ('plain', 'expanded', 'located', 'concated', 'joined', 'reqfile', 'libload')}
        for p in files.values():
            p.write_text(";; library\n")
        cases = {
            'plain': '(load "dir/plain.el" nil t)',
            'expanded': '(load (expand-file-name "sub/expanded.el" dir) nil t)',
            'located': '(load (locate-library "located.el") nil t t)',
            'concated': '(load (concat dir "/concated.el") nil t)',
            'joined': '(load (file-name-concat dir "sub" "joined.el") nil t)',
            'reqfile': '(require \'some-alias "dir/reqfile.el")',
            'libload': '(load-library "libload")',
        }
        expected = {}
        for name, form in cases.items():
            suite = self.tests / f's-{name}.el'
            suite.write_text(f"{form}\n(ert-deftest t-{name} () (should t))\n")
            expected[files[name]] = {suite}
        # Dynamic suffix-only concat must not match an empty stem.
        dyn = self.tests / 's-dyn.el'
        dyn.write_text('(load (concat base ".el") nil t)\n(ert-deftest t-dyn () (should t))\n')
        self.assertEqual(impact.ert_suites(files.values(), self.lisp, [self.tests], None), expected)

    def test_cache_warm_reuse_and_invalidation(self):
        source = self.lisp / 'alpha.el'
        source.write_text("(defun alpha-fn () 1)\n(provide 'alpha)\n")
        suite_a = self.tests / 'a-tests.el'
        suite_a.write_text("(require 'alpha)\n(ert-deftest a-ok () (should t))\n")
        suite_b = self.tests / 'b-tests.el'
        suite_b.write_text("(ert-deftest b-ok () (should t))\n")

        # Cold run populates cache.
        self.assertEqual(impact.ert_suites([source], self.lisp, [self.tests], None), {source: {suite_a}})
        cache_files = list(self.cache.glob('*.json'))
        self.assertTrue(cache_files)

        # Warm run reuses cached test entries without re-scanning test files.
        with patch.object(ert_index, 'scan_file', wraps=ert_index.scan_file) as spy:
            self.assertEqual(impact.ert_suites([source], self.lisp, [self.tests], None), {source: {suite_a}})
            scanned = [call.args[0] for call in spy.call_args_list]
            self.assertEqual(scanned, [source])

        # Edit existing test file -> invalidates immediately.
        suite_b.write_text("(require 'alpha)\n(ert-deftest b-ok () (should t))\n")
        self.assertEqual(impact.ert_suites([source], self.lisp, [self.tests], None), {source: {suite_a, suite_b}})

        # Same-tick, same-byte-length overwrite must not serve stale data.
        fresh = self.tests / 'fresh-tests.el'
        fresh.write_text("(require 'alpha)\n(ert-deftest f-ok () (should t))\n")
        self.assertIn(fresh, impact.ert_suites([source], self.lisp, [self.tests], None)[source])
        fresh.write_text("(require 'other)\n(ert-deftest f-ok () (should t))\n")
        self.assertNotIn(fresh, impact.ert_suites([source], self.lisp, [self.tests], None)[source])

        # Addition and deletion of test files are reflected immediately.
        added = self.tests / 'added-tests.el'
        added.write_text("(ert-deftest added-ok () (should (alpha-fn)))\n")
        self.assertEqual(impact.ert_suites([source], self.lisp, [self.tests], None),
                         {source: {suite_a, suite_b, added}})
        added.unlink()
        self.assertEqual(impact.ert_suites([source], self.lisp, [self.tests], None),
                         {source: {suite_a, suite_b}})

        # Corrupt cache file falls back cleanly and rebuilds.
        for cf in self.cache.glob('*.json'):
            cf.write_text('{not valid json')
        self.assertEqual(impact.ert_suites([source], self.lisp, [self.tests], None),
                         {source: {suite_a, suite_b}})

        # Disabled cache still computes accurate results without writing files.
        for cf in cache_files:
            cf.unlink()
        with patch.dict(os.environ, {'ROMACS_ERT_INDEX_CACHE': 'off'}):
            self.assertEqual(impact.ert_suites([source], self.lisp, [self.tests], None),
                             {source: {suite_a, suite_b}})
        self.assertFalse(list(self.cache.iterdir()))


class Select(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.root = Path(tempfile.mkdtemp())
        cls.metadata = workspace(cls.root)

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.root)

    def select(self, *paths, **options):
        return impact.select(paths, self.root, self.metadata, **options)

    def test_desktop_change_reaches_its_python_suite_without_rust(self):
        names = ['assets/romacs.desktop', 'tools/install-desktop', 'README.md',
                 'tools/tests/test_install_desktop.py']
        answer = self.select(*names)
        self.assertEqual(answer['filter'], '')
        self.assertEqual(answer['python'], ['tools/tests/test_install_desktop.py'])
        mixed = self.select(*names, 'crates/romacs-vm/src/gc.rs')
        self.assertEqual(mixed['python'], answer['python'])
        self.assertEqual(mixed['filter'], self.select('crates/romacs-vm/src/gc.rs')['filter'])
        self.assertTrue(self.select(*names, 'tools/unmapped')['everything'])
        self.assertTrue(self.select('crates/romacs-display-runtime/assets/romacs.desktop')['filter'])

    def test_worktree_pruning_reaches_its_isolated_git_suite(self):
        answer = self.select('tools/worktree-prune')
        self.assertEqual(answer['filter'], '')
        self.assertEqual(answer['python'], ['tools/tests/test_worktree_prune.py'])

    def test_lint_runner_has_a_quick_suite_only(self):
        self.assertEqual(impact.python_files(['tools/romacs-lint'], quick=True), ['tools/tests/test_romacs_lint.py'])
        self.assertTrue(self.select('tools/romacs-lint')['everything'])

    def test_a_change_to_git_queries_runs_their_callers_in_the_edit_loop(self):
        paths = ['tools/lib/git_changes.py']
        self.assertEqual(impact.python_files(paths, quick=True), [
            'tools/tests/test_agents_md.py', 'tools/tests/test_dev_check.py',
            'tools/tests/test_gate_changed.py', 'tools/tests/test_impact.py'])
        self.assertTrue(self.select(*paths)['everything'])

    def test_install_checks_both_consumers_and_host_tests_use_their_owner(self):
        self.assertEqual(impact.python_files(['tools/install.sh']),
                         ['tools/tests/test_cef_packaging.py', 'tools/tests/test_install.py'])
        paths = impact.quick_paths(['tools/tests/test_elisp_runner.py'])
        self.assertEqual(paths, {'crates/romacs-vm/tests/elisp_runner.rs'})
        self.assertFalse(impact.python_files(paths, quick=True))

    def test_quick_uses_direct_targets_and_keeps_unmapped_paths_visible(self):
        plan = impact.quick_runs(['crates/romacs-vm/src/gc.rs', 'crates/romacs-vm-gui/tests/scaling.rs'],
                                 self.root, self.metadata)
        self.assertEqual(plan, [('romacs-vm', ['--lib'], 'all()'),
                                ('romacs-vm-gui', ['--test', 'all'], 'binary_id(=romacs-vm-gui::all) & test(/^(scaling)::/)')])
        self.assertIsNone(impact.quick_runs(['Cargo.lock'], self.root, self.metadata))

    def test_quick_builds_only_the_targets_it_names(self):
        names = ['crates/romacs-vm/' + path for path in
                 ('src/request_code.rs', 'tests/quit_async.rs', 'tests/pane_header.rs', 'tests/plain.rs')]
        (package, flags, rule), = impact.quick_runs(names, self.root, self.metadata)
        self.assertEqual(package, 'romacs-vm')
        self.assertEqual(flags, ['--lib', '--test', 'all', '--test', 'gnu', '--test', 'plain'])
        for term in ('kind(lib)', '::all)', '::gnu)', '::plain)', 'quit_async', 'pane_header'):
            self.assertIn(term, rule)
        self.assertNotIn('lisp_tree_compiles', rule)

    def test_a_crates_source_reaches_its_tests_and_its_dependents(self):
        found = self.select('crates/romacs-vm/src/gc.rs')
        self.assertEqual(set(found['packages']), {'romacs-vm', 'romacs-vm-gui'})
        self.assertIn('package(romacs-vm-gui)', found['filter'])
        self.assertNotIn('romacs-display-runtime', found['filter'].replace('time_discipline', ''))

    def test_a_crate_nothing_depends_on_reaches_only_itself(self):
        found = self.select('crates/romacs-vm-test-build/src/lib.rs')
        self.assertEqual(set(found['packages']), {'romacs-vm-test-build'})
        self.assertEqual(found['harnesses'], {})

    def test_a_changed_crate_runs_its_structural_rule(self):
        found = self.select('crates/romacs-display-runtime/src/lib.rs')
        self.assertIn(impact.CRATE_RULES['romacs-display-runtime'], found['filter'])

    def test_a_change_the_editor_reaches_calls_for_every_standard_harness(self):
        found = self.select('crates/romacs-vm/src/gc.rs')
        self.assertEqual(set(found['harnesses']), set(impact.HARNESSES))

    def test_display_and_render_stages_are_selected_together(self):
        stages = {'display_stages', 'render_stages'}
        for path in ('lisp/agents/romacs-agent-chat.el', 'lisp/ui/romacs-list.el',
                     'crates/romacs-display-runtime/src/lib.rs', 'Cargo.lock',
                     'crates/romacs-vm-gui/harness/display_stages_live.py',
                     'crates/romacs-vm-gui/harness/render_stages_live.py'):
            with self.subTest(path):
                self.assertEqual(stages & self.select(path)['harnesses'].keys(), stages)
        for path in ('doc/x.org', 'crates/romacs-vm/tests/quit_async.rs',
                     'crates/romacs-vm-gui/harness/live_oracle.py'):
            with self.subTest(path):
                self.assertFalse(stages & self.select(path)['harnesses'].keys())

    def test_a_test_file_reaches_its_tests_alone(self):
        found = self.select('crates/romacs-vm/tests/quit_async.rs')
        self.assertEqual((found['packages'], set(found['files'])), ({}, {'romacs-vm::quit_async'}))
        self.assertIn(impact.test_file('romacs-vm::quit_async'), found['filter'])

    def test_a_test_file_is_named_in_its_packages_folded_targets_only(self):
        self.assertEqual(impact.test_file('romacs-vm-gui::samples'),
                         'binary_id(romacs-vm-gui::samples) | ((binary_id(romacs-vm-gui::all)) & test(/^samples::/))')
        self.assertIn('binary_id(romacs-vm::gnu)', impact.test_file('romacs-vm::plain'))
        self.assertEqual(impact.test_file('romacs-display-runtime::x'), 'binary_id(romacs-display-runtime::x)')

    def test_a_standalone_list_reaches_only_its_own_package(self):
        found = self.select('crates/romacs-vm/tests/all/standalone.txt')
        self.assertEqual(set(found['packages']), {'romacs-vm'})
        runs = {package: flags for package, flags, _ in impact.runs(found, self.root)}
        self.assertEqual(runs['romacs-vm'], ['--lib', '--bins', '--test', 'all', '--test', 'gnu', '--test', 'plain'])

    def test_a_support_file_reaches_the_tests_that_include_it_through_another(self):
        found = self.select('crates/romacs-vm/tests/support/gnu_lisp.rs')
        self.assertEqual(set(found['files']), {'romacs-vm::pane_header'})

    def test_a_support_file_included_by_include_reaches_its_includers(self):
        self.assertEqual(set(self.select('crates/romacs-vm/tests/support/pinned_gnu.rs')['files']), {'romacs-vm::filelock'})

    def test_a_support_file_no_test_names_reaches_its_whole_package(self):
        self.assertIn('romacs-vm', self.select('crates/romacs-vm/tests/support/orphan.rs')['packages'])

    def test_runs_give_one_run_a_package_with_its_own_terms(self):
        runs = impact.runs(self.select('crates/romacs-vm-gui/src/main.rs', 'crates/romacs-vm/tests/quit_async.rs'), self.root)
        found = {package: (flags, terms) for package, flags, terms in runs}
        # main.rs dispatches the installer's tree compile, which runs; the tree check is left out.
        gated = impact.test_file('romacs-vm-gui::lisp_tree_compiles')
        self.assertEqual(found['romacs-vm-gui'], (['--lib', '--bins', '--test', 'all'], f'(package(romacs-vm-gui)) & not ({gated})'))
        self.assertIn(impact.test_file('romacs-vm::quit_async'), found['romacs-vm'][1])
        self.assertNotIn('romacs-vm-gui', found['romacs-vm'][1])
        self.assertIsNone(impact.runs(self.select('Cargo.lock'), self.root))

    def test_a_package_without_folded_targets_runs_its_test_targets(self):
        # --lib refuses a package that has no library (romacs-gnu-tests); --tests takes what it has.
        runs = {package: flags for package, flags, _ in impact.runs(self.select('crates/romacs-display-runtime/src/lib.rs'), self.root)}
        self.assertEqual(runs['romacs-display-runtime'], ['--tests'])

    def test_runs_can_leave_rules_out(self):
        slow = impact.test_file('romacs-vm::compile_boundaries')
        # A package the change does not reach directly still runs structural rules when another
        # Rust test is reached: a rule left is not named.
        quick = {package: terms for package, _, terms in
                 impact.runs(self.select('crates/romacs-vm-gui/tests/samples.rs'), self.root,
                             leave=('romacs-vm::compile_boundaries',))}
        self.assertNotIn(slow, quick['romacs-vm'])
        self.assertIn(impact.test_file('romacs-vm::reentry_sites'), quick['romacs-vm'])
        # A package it reaches runs whole, less the rule left.
        whole = {package: terms for package, _, terms in
                 impact.runs(self.select('crates/romacs-vm/src/gc.rs'), self.root, leave=('romacs-vm::compile_boundaries',))}
        self.assertEqual(whole['romacs-vm'], f'(package(romacs-vm)) & not ({slow})')

    def test_a_fixture_reaches_the_tests_that_name_it(self):
        self.assertEqual(set(self.select('crates/romacs-vm-gui/tests/fixtures/sample.el')['files']),
                         {'romacs-vm-gui::samples'})

    def test_a_harness_module_reaches_the_harnesses_that_import_it_and_the_tests_that_run_them(self):
        found = self.select('crates/romacs-vm-gui/harness/live_oracle.py')
        self.assertEqual(set(found['harnesses']), {'scaling', 'world'})
        self.assertEqual(set(self.select('crates/romacs-vm-gui/harness/scaling_live.py')['files']),
                         {'romacs-vm-gui::scaling'})

    def test_runtime_lisp_reaches_its_readers_the_editor_and_the_lisp_tier(self):
        found = self.select('lisp/session/x.el')
        self.assertEqual(set(found['packages']), {'romacs-vm', 'romacs-vm-gui'})
        self.assertEqual(found['lisp'], ['lisp/session/x.el'])
        self.assertEqual(set(found['harnesses']), set(impact.HARNESSES))

    def test_select_scans_sources_once_per_data_tree_per_call(self):
        paths = ('lisp/z.el', 'test/b.el', 'lisp/a.el', 'test/a.el')
        dirs, _ = impact.workspace(self.metadata)

        def packages():
            sources = Mock(wraps=impact.rust_sources(self.root, dirs))
            with patch.object(impact, 'rust_sources', return_value=sources):
                found = self.select(*paths, landing=True)
            self.assertEqual(found['lisp'], sorted(paths))
            self.assertEqual(sources.items.call_count, 2)
            return found['packages']

        first = packages()
        self.assertEqual(first['romacs-vm'], 'reads lisp/ (lisp/a.el)')
        self.assertEqual(first['romacs-display-runtime'], 'reads test/ (test/a.el)')
        reader = self.root / 'crates/romacs-vm/tests/support/gnu_lisp.rs'
        self.addCleanup(reader.write_text, reader.read_text())
        reader.write_text('')
        self.assertNotIn('romacs-vm', packages())

    def test_a_gated_test_runs_only_for_its_paths(self):
        gated, install = 'romacs-vm-gui::lisp_tree_compiles', 'romacs-vm-gui::compiled_lisp_install'
        both = f'{impact.test_file(install)} | {impact.test_file(gated)}'
        for path in ('lisp/session/x.el', 'crates/romacs-vm/src/gc.rs'):
            with self.subTest(path):
                found = self.select(path)
                self.assertIn('romacs-vm-gui', found['packages'])
                self.assertEqual(found['leave'], [install, gated])
                self.assertIn(f'not ({both})', found['filter'])
                gui = {package: terms for package, _, terms in impact.runs(found, self.root)}['romacs-vm-gui']
                self.assertTrue(gui.endswith(f'& not ({both})'), gui)
        for path in ('crates/romacs-vm/src/compiled_lisp/tree.rs', 'crates/romacs-vm/src/request_code.rs',
                     'crates/romacs-vm/src/closure_key.rs',
                     'lisp/elisp/compiler/romacs-compile.el',
                     'lisp/elisp/macroexp.el', 'crates/romacs-vm-gui/tests/lisp_tree_compile_failures.txt',
                     'crates/romacs-vm-gui/tests/lisp_tree_compiles.rs'):
            with self.subTest(path):
                self.assertNotIn(gated, self.select(path)['leave'])
        # An installer's tree compile runs for the store, the world store, batch.rs and main.rs.
        for path in ('crates/romacs-vm/src/compiled_lisp/tree.rs', 'crates/romacs-vm/src/world/store.rs',
                     'crates/romacs-vm/src/world/store/keyed.rs',
                     'crates/romacs-vm-gui/src/batch.rs', 'crates/romacs-vm-gui/src/main.rs',
                     'crates/romacs-vm-gui/tests/compiled_lisp_install.rs'):
            with self.subTest(path):
                self.assertNotIn(install, self.select(path)['leave'])
        self.assertEqual(self.select('crates/romacs-vm/src/compiled_lisp/tree.rs')['leave'], [])
        self.assertEqual(self.select('lisp/elisp/macroexp.el')['leave'], [install])
        self.assertEqual(self.select('lisp/session/x.el', 'Cargo.lock')['leave'], [], 'everything runs it')
        # The paths are read once: a generator of them gates as a list does.
        once = impact.select((p for p in ['lisp/session/x.el', 'crates/romacs-vm/src/request_code.rs']), self.root, self.metadata)
        self.assertEqual(once['leave'], [install])
        self.assertEqual(impact.select((p for p in ['lisp/session/x.el']), self.root, self.metadata)['leave'], [install, gated])

    def test_a_rule_adds_its_harness(self):
        self.assertIn('agent', self.select('crates/romacs-vm-gui/harness/agent_live.py')['harnesses'])
        self.assertIn('startup_failed', self.select('crates/romacs-vm-gui/src/loading.rs')['harnesses'])
        self.assertIn('startup_failed', self.select('crates/romacs-vm-gui/harness/exit_live.py')['harnesses'])
        self.assertNotIn('startup_failed', self.select('crates/romacs-vm-gui/src/fonts.rs')['harnesses'])
        self.assertIn('live_update', self.select('lisp/session/live/romacs-live.el')['harnesses'])
        self.assertIn('live_update', self.select('crates/romacs-vm-gui/harness/live_update_live.py')['harnesses'])
        self.assertIn('agent', self.select('lisp/agents/service/romacs-agent-service-peer.el')['harnesses'])
        self.assertIn('agent', self.select('lisp/ui/romacs-list.el')['harnesses'])
        # A rule naming one library holds wherever the tree keeps it, and for that library alone.
        self.assertIn('gui_keys', self.select('lisp/text/romacs-editing.el')['harnesses'])
        self.assertIn('working', self.select('lisp/editing/romacs-animate.el')['harnesses'])
        self.assertNotIn('working', self.select('lisp/ui/romacs-animate-extra.el')['harnesses'])
        self.assertNotIn('agent', self.select('lisp/ui/romacs-listing.el')['harnesses'])
        headless = self.select('tools/lib/headless.py')
        self.assertFalse(headless['everything'])
        self.assertIn('agent', headless['harnesses'])
        self.assertEqual(headless['packages'], {})

    def test_documentation_and_standalone_benchmarks_reach_no_rust_tests(self):
        for paths in ((), ('doc/x.org', 'AGENTS.md', 'README.md', 'tools/tests/test_x.py',
                           'crates/romacs-vm-gui/harness/perfbench/readme.py',
                           'crates/romacs-vm-gui/harness/bench/bench.py',
                           'crates/romacs-vm-gui/harness/keypath/measure.py',
                           'tools/compat', 'tools/lib/compat_ert.py',
                           'tools/romacs-headless', 'tools/lib/headless_mcp.py',
                           'crates/romacs-vm-gui/harness/compat/journeys_live.py'),
                      ('tools/cef/build-cef.sh', 'tools/cef/package-cef.sh', 'tools/cef/widevine.py')):
            for landing in (False, True):
                with self.subTest(paths=paths, landing=landing):
                    found = self.select(*paths, landing=landing)
                    self.assertEqual((found['packages'], found['files'], found['harnesses'],
                                      found['packages_to_build'], found['filter']), ({}, {}, {}, [], ''))
                    self.assertEqual(impact.runs(found, self.root), [])
        # A caller (dev-check's everything fallback) can still ask for structural rules explicitly.
        structural = {package for package, _, _ in impact.runs(self.select('doc/x.org'), self.root, structural=True)}
        self.assertEqual(structural, {b.split('::')[0] for b in impact.STRUCTURAL})

    def test_harness_only_change_reaches_no_rust_tests(self):
        for landing in (False, True):
            with self.subTest(landing=landing):
                found = self.select('crates/romacs-vm-gui/harness/live_oracle.py', landing=landing)
                self.assertEqual((found['packages'], found['files'], found['packages_to_build'], found['filter']),
                                 ({}, {}, [], ''))
                self.assertEqual(set(found['harnesses']), {'scaling', 'world'})
                self.assertEqual(impact.runs(found, self.root), [])

    def test_what_cannot_be_mapped_runs_everything(self):
        for path in ('Cargo.lock', 'tools/gate', 'tools/lib/gate_evidence.py', 'tools/lib/impact.py', 'tools/lib/ert_index.py', 'rust-toolchain.toml'):
            with self.subTest(path):
                found = self.select('crates/romacs-vm/tests/quit_async.rs', path)
                self.assertEqual((found['everything'], found['filter'], found['reasons']), (True, None, [path]))
        self.assertEqual(impact.python_files(['tools/lib/gate_evidence.py'], quick=True),
                         ['tools/tests/test_dev_receipt.py', 'tools/tests/test_gate_evidence.py'])
        self.assertEqual(impact.python_files(['tools/lib/ert_index.py'], quick=True),
                         ['tools/tests/test_impact.py', 'tools/tests/test_module_ert.py'])

    def test_the_command_prints_the_same_answer(self):
        found = subprocess.run([sys.executable, '-B', str(ROOT / 'tools/lib/impact.py'), 'select', '--root',
                                str(self.root), 'crates/romacs-vm/tests/quit_async.rs'],
                               capture_output=True, text=True, check=True).stdout
        self.assertIn('"romacs-vm::quit_async"', found)

    def test_default_and_explicit_non_landing_keep_the_original_json_bytes(self):
        # Digests of the original selector's JSON, including field order and whitespace.
        cases = {
            'crates/romacs-vm/src/gc.rs': 'cfe12c66af22fb94d455a4c3e7be6d0022d5d1bc314660574c6798417447cc50',
            'lisp/vm/insdel.el': '67fc06bd95f6c65c9fa5fb5a18fc2e3893a84193768cbb7b01209dcc48f5a5e7',
            'crates/romacs-vm-gui/src/loading.rs': '64020e1a8da5fb65b9660a7de67bf6d70fc6ad7a8c29b669b4a4723244422364',
            'crates/romacs-vm-gui/harness/live_oracle.py': '85add523a815d87a0618cb009358b603d3f6ccf2fe3bd5d3393ecb92ec65af0b',
            'lisp/emacs-lisp/macroexp.el': '4accf966af910ef02d23c1557e05cc099e974db26e251a6a2ada9c639e49f9b5',
            'crates/romacs-vm/src/compiled_lisp/tree.rs': '8d4521cb995ba4076c08b9b86a102e7e3522bf6208668dba14a6405bb8bfc69e',
        }
        for path, digest in cases.items():
            with self.subTest(path):
                default = json.dumps(self.select(path), indent=1) + '\n'
                explicit = json.dumps(self.select(path, landing=False), indent=1) + '\n'
                self.assertEqual(explicit, default)
                self.assertEqual(hashlib.sha256(default.encode()).hexdigest(), digest)

    def test_landing_crate_source_selects_only_its_package(self):
        found = self.select('crates/romacs-vm/src/gc.rs', landing=True)
        self.assertEqual((set(found['packages']), found['files'], found['harnesses']), ({'romacs-vm'}, {}, {}))

    def test_landing_keeps_runtime_lisp_readers_and_editor(self):
        found = self.select('lisp/vm/insdel.el', landing=True)
        self.assertEqual(set(found['packages']), {'romacs-vm', 'romacs-vm-gui'})
        self.assertEqual(found['lisp'], ['lisp/vm/insdel.el'])
        self.assertEqual(found['harnesses'], {})

    def test_landing_tree_reader_does_not_select_its_dependents(self):
        found = self.select('test/data', landing=True)
        self.assertEqual(set(found['packages']), {'romacs-display-runtime'})

    def test_landing_harnesses_follow_rules_and_script_users(self):
        for path, expected in (
            ('crates/romacs-vm-gui/src/loading.rs', {'startup_failed'}),
            ('crates/romacs-vm-gui/harness/live_oracle.py', {'scaling', 'world'}),
            ('crates/romacs-vm-gui/harness/render_stages_live.py', {'display_stages', 'render_stages'}),
        ):
            with self.subTest(path):
                self.assertEqual(set(self.select(path, landing=True)['harnesses']), expected)

    def test_landing_keeps_gated_tests_for_matching_paths(self):
        tree = 'romacs-vm-gui::lisp_tree_compiles'
        install = 'romacs-vm-gui::compiled_lisp_install'
        lisp = self.select('lisp/emacs-lisp/macroexp.el', landing=True)
        self.assertEqual(lisp['leave'], [install])
        rust = self.select('crates/romacs-vm/src/compiled_lisp/tree.rs', landing=True)
        self.assertEqual(set(rust['packages']), {'romacs-vm'})
        self.assertEqual(set(rust['files']), {tree, install})
        self.assertIn('romacs-vm-gui', rust['packages_to_build'])
        self.assertEqual(rust['leave'], [])
        runs = {package: terms for package, _, terms in impact.runs(rust, self.root)}
        both = f'{impact.test_file(install)} | {impact.test_file(tree)}'
        self.assertIn(both, rust['filter'])
        self.assertEqual(runs['romacs-vm-gui'], both)

    def test_landing_everything_keeps_the_original_answer(self):
        paths = ('Cargo.toml', 'lisp/ui/romacs-list.el')
        found = self.select(*paths, landing=True)
        self.assertTrue(found['everything'])
        self.assertEqual(found['reasons'], ['Cargo.toml'])
        self.assertEqual(found, self.select(*paths))
        self.assertIsNone(impact.runs(found, self.root))

    def test_both_commands_accept_landing(self):
        path = 'crates/romacs-vm/src/compiled_lisp/tree.rs'
        for command in ('select', 'plan'):
            with self.subTest(command):
                found = subprocess.run([sys.executable, '-B', str(ROOT / 'tools/lib/impact.py'), command,
                                        '--landing', '--root', str(self.root), path],
                                       capture_output=True, text=True, check=True).stdout
                answer = self.select(path, landing=True)
                expected = answer if command == 'select' else impact.runs(answer, self.root)
                self.assertEqual(found, json.dumps(expected, indent=1) + '\n')


if __name__ == '__main__':
    unittest.main()
