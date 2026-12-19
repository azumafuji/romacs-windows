"""Exercise the module ERT command with real GNU ERT and negative hosts."""
import errno
import hashlib
import json
import os
import runpy
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]


class ModuleERT(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        binary = os.environ.get('ROMACS_GNU_ORACLE')
        if not binary or not Path(binary).is_file():
            raise RuntimeError('Set ROMACS_GNU_ORACLE to the pinned GNU executable')
        cls.binary = Path(binary).resolve()

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.home = Path(self.temp.name)
        self.fixture = self.home / 'tests.el'
        self.fixture.write_text(''';;; -*- lexical-binding: t -*-
(require 'ert)
(ert-deftest fixture-pass () (should (= 2 (+ 1 1))))
(ert-deftest fixture-fail () (should (= 2 3)))
(ert-deftest fixture-error () (error "ordinary fixture error"))
(ert-deftest fixture-skip () (ert-skip "fixture"))
''')

    def invoke(self, *args, binary=None, make=False):
        env = os.environ.copy()
        # The fixture file runs in a moment on a quiet host; the make target
        # boots a real session and runs a real module file, about 8 s of CPU.
        # Both start the host, which a host at load 150 stretches past 20 s.
        # Each bound is what a hang would take, not what a quiet host takes
        # (romacs#54).
        file_timeout, run_timeout = ('300', 600) if make else ('120', 240)
        env.update(MODULE='', SELECTOR='t', TEST_FILES='', EMACS_TEST_TIMEOUT=file_timeout,
                   ROMACS_TEST_BINARY=str(binary or self.binary), ROMACS_TEST_STORE=str(self.home / 'store'))
        if make:
            command = ['make', '--no-print-directory', 'check-gnosis-agent-romacs', *args]
        else:
            command = [sys.executable, str(ROOT / 'tools/test-ert'),
                       '--file', str(self.fixture), *args]
        return subprocess.run(command, cwd=ROOT, env=env, capture_output=True,
                              text=True, timeout=run_timeout)

    def test_real_ert_pass_failure_error_and_skips(self):
        for name, success in [('pass', True), ('fail', False), ('error', False)]:
            with self.subTest(name=name):
                result = self.invoke('--selector', 'fixture-' + name)
                self.assertEqual(result.returncode == 0, success, result.stdout + result.stderr)
                self.assertIn('selected=1 started=1 completed=1', result.stdout)
        result = self.invoke()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('passed=1 failed=2 skipped=1', result.stdout)
        result = self.invoke('--selector', 'fixture-skip')
        self.assertEqual(result.returncode, 2)
        self.assertIn('All selected tests skipped', result.stderr)

    def test_empty_invalid_selectors_and_load_errors(self):
        for selector in ['"absent"', '(invalid-selector)', '"["']:
            with self.subTest(selector=selector):
                result = self.invoke('--selector', selector)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn('ERT incomplete', result.stderr)
        self.fixture.write_text('(error "suite load failure")')
        result = self.invoke()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('suite load failure', result.stdout)

    def test_missing_and_zero_exit_hosts_fail(self):
        result = self.invoke(binary=self.home / 'missing')
        self.assertNotEqual(result.returncode, 0)
        fake = self.home / 'empty-host'
        fake.write_text('#!/bin/sh\nexit 0\n')
        fake.chmod(0o700)
        result = self.invoke(binary=fake)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('incomplete ERT report', result.stderr)

    def test_source_changes_without_host_rebuild(self):
        before = hashlib.sha256(self.binary.read_bytes()).digest()
        self.assertEqual(self.invoke('--selector', 'fixture-pass').returncode, 0)
        self.fixture.write_text('(ert-deftest fixture-pass () (should nil))')
        result = self.invoke('--selector', 'fixture-pass')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('failed=1', result.stdout)
        self.assertEqual(before, hashlib.sha256(self.binary.read_bytes()).digest())

    def test_make_launches_real_module_suite(self):
        result = self.invoke(make=True)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn('gnosis-test-agent-romacs.el', result.stdout)
        self.assertIn('ERT complete:', result.stdout)

    def test_a_host_leaves_nothing_in_a_group_of_its_own(self):
        # A world builder runs in a process group of its own; it must not outlive
        # the host that started it, whether the host ends or times out.
        for hang in (False, True):
            fake = self.home / 'grouping-host'
            pidfile = self.home / f'grouped-{hang}.pid'
            fake.write_text(f'''#!{sys.executable}
import pathlib, subprocess, time
child = subprocess.Popen(["sleep", "30"], process_group=0)
pathlib.Path({str(pidfile)!r}).write_text(str(child.pid))
time.sleep(30 if {hang!r} else 0)
''')
            fake.chmod(0o700)
            self.invoke('--timeout', '2', binary=fake)
            state = Path(f'/proc/{int(pidfile.read_text())}/stat')
            if state.exists():
                self.assertEqual(state.read_text().rsplit(')', 1)[1].split()[0], 'Z')

    def test_nothing_a_host_started_writes_after_its_file(self):
        # An editor's subprocesses each run in a session of their own, and
        # `setsid --fork' orphans its child: both write into the file's HOME
        # after the host ends, until the runner has ended them.  Each records
        # its pid here, by its host's.
        writer = '''import os, pathlib, sys, time
pidfile = pathlib.Path(sys.argv[1])
pidfile.with_suffix(".new").write_text(str(os.getpid()))
pidfile.with_suffix(".new").rename(pidfile)
for count in range(100000):
    try:
        pathlib.Path(os.environ["HOME"], f"late-{os.getpid()}-{count}").write_text("")
    except OSError:
        pass
    time.sleep(0.001)
'''
        fake = self.home / 'escaping-host'
        fake.write_text(f'''#!{sys.executable}
import os, pathlib, subprocess, sys, time
print("HOME", os.environ["HOME"], flush=True)
own, orphan = [pathlib.Path({str(self.home)!r}, f"{{kind}}-{{os.getpid()}}.pid") for kind in ("own", "orphan")]
subprocess.Popen([sys.executable, "-c", {writer!r}, own], start_new_session=True)
subprocess.run(["setsid", "--fork", sys.executable, "-c", {writer!r}, orphan], check=True)
while not (own.exists() and orphan.exists()):
    time.sleep(0.01)
''')
        fake.chmod(0o700)
        self.addCleanup(self.kill_recorded)
        result = self.invoke(binary=fake)
        self.assertNotIn('Traceback', result.stderr)
        self.assertIn('ERT complete:', result.stdout)
        escapees = sorted(self.home.glob('*.pid'))
        self.assertEqual(len(escapees), 4, 'two from the world build, two from the file')
        for pidfile in escapees:
            state = Path(f'/proc/{int(pidfile.read_text())}/stat')
            alive = state.exists() and state.read_text().rsplit(')', 1)[1].split()[0] != 'Z'
            self.assertFalse(alive, f'{pidfile.stem} outlived its host')
        homes = [line.split(' ', 1)[1] for line in result.stdout.splitlines() if line.startswith('HOME ')]
        self.assertTrue(homes, result.stdout)
        self.assertFalse(any(Path(home).exists() for home in homes), 'a late write kept the HOME')

    def kill_recorded(self):
        for pidfile in self.home.glob('*.pid'):
            try:
                os.kill(int(pidfile.read_text()), signal.SIGKILL)
            except (ProcessLookupError, ValueError):
                pass

    def test_an_orphan_that_ends_is_gone_while_its_host_runs(self):
        # A test that waits for a detached process by its pid sees it end,
        # as it would with init its parent: never a zombie until the file ends.
        fake = self.home / 'waiting-host'
        fake.write_text(f'''#!{sys.executable}
import os, pathlib, subprocess, time
pidfile = pathlib.Path(os.environ["HOME"], "orphan")
subprocess.run(["setsid", "--fork", "sh", "-c", f"echo $$ > {{pidfile}}.new && mv {{pidfile}}.new {{pidfile}}"], check=True)
while not pidfile.exists():
    time.sleep(0.01)
state = pathlib.Path(f"/proc/{{int(pidfile.read_text())}}/stat")
for _ in range(500):
    if not state.exists():
        break
    time.sleep(0.01)
print("ORPHAN", "gone" if not state.exists() else "left", flush=True)
''')
        fake.chmod(0o700)
        result = self.invoke(binary=fake)
        self.assertIn('ORPHAN gone', result.stdout)
        self.assertNotIn('ORPHAN left', result.stdout)

    def test_focused_plan_needs_no_host_and_refuses_partial_selection(self):
        suite = 'test/romacs/lisp/line-move-tests.el'
        command = [sys.executable, '-IB', 'tools/test-ert', '--plan', '--related', suite,
                   '--binary', str(self.home / 'absent')]
        env = dict(os.environ, MODULE='', TEST_FILES='')
        def plan(*extra):
            return subprocess.run([*command, *extra], cwd=ROOT, env=env, capture_output=True, text=True)
        result = plan()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), suite)
        partial = plan('--related', 'lisp/missing.el')
        self.assertEqual(partial.returncode, 2)
        self.assertEqual(partial.stdout.strip(), suite)
        self.assertIn('lisp/missing.el', partial.stderr)
        self.assertEqual(plan('--file', suite).returncode, 2)

    def test_focused_pass_does_not_cover_a_skipped_or_filtered_suite(self):
        native = 'test/packages/keymap-popup/keymap-popup-native-tests.el'
        batch = 'test/romacs/lisp/frame-batch-tests.el'
        command = [sys.executable, '-IB', 'tools/test-ert', '--related', native,
                   '--related', batch, '--binary', str(self.binary), '--store', str(self.home)]
        env = dict(os.environ, MODULE='', TEST_FILES='')
        for selector in ('t', '"^frame-batch-"'):
            with self.subTest(selector=selector):
                result = subprocess.run([*command, '--selector', selector], cwd=ROOT, env=env,
                                        capture_output=True, text=True, timeout=120)
                self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
                self.assertIn('passed=1', result.stdout)
                self.assertIn(native, result.stderr)

    def test_only_imported_results_do_not_cover_an_edited_suite(self):
        suite = 'test/romacs/lisp/romacs-buffer-switch-parity-tests.el'
        command = [sys.executable, '-IB', 'tools/test-ert', '--binary', str(self.binary),
                   '--store', str(self.home), '--selector', 'romacs-buffer-switch-dedicated-nil']
        for mode, status in [('--file', 0), ('--related', 2)]:
            with self.subTest(mode=mode):
                result = subprocess.run([*command, mode, suite], cwd=ROOT, timeout=120,
                                        env=dict(os.environ, MODULE='', TEST_FILES=''),
                                        capture_output=True, text=True)
                self.assertEqual(result.returncode, status, result.stdout + result.stderr)
                self.assertIn('passed=1', result.stdout)
                if status:
                    self.assertIn(suite, result.stderr)

    def test_focused_suite_follows_fixture_users(self):
        command = [sys.executable, '-IB', 'tools/test-ert', '--plan', '--related',
                   'test/romacs/lisp/romacs-agent-log-tests.el']
        result = subprocess.run(command, cwd=ROOT, env=dict(os.environ, MODULE='', TEST_FILES=''),
                                capture_output=True, text=True, check=True)
        self.assertIn('test/romacs/lisp/romacs-agent-log-width-tests.el', result.stdout.splitlines())

    def test_changed_uses_the_same_ert_roots_as_quick(self):
        runner = runpy.run_path(str(ROOT / 'tools/test-ert'))
        suite = 'test/romacs/lisp/line-move-tests.el'
        paths = [suite, 'test/romacs/romacs-test/other.el', 'test/gnu/helper.el']
        args = unittest.mock.Mock(changed=True, base='beta', transitive=False)
        with patch.object(runner['impact'], 'changed', return_value=paths):
            files, coverage = runner['focused'](args)
        self.assertEqual(files, [ROOT / suite])
        self.assertEqual(coverage, {ROOT / suite: {ROOT / suite}})

    def test_cli_prepares_and_runs_the_checkout_despite_an_outer_runtime(self):
        fake = self.home / 'host'
        record = self.home / 'roots'
        fake.write_text(f'''#!{sys.executable}
import json, os
with open({str(record)!r}, 'a') as runs:
    runs.write(json.dumps([os.environ.get(k) for k in ('ROMACS_RUNTIME_ROOT', 'ROMACS_LISP_DIR')]) + '\\n')
''')
        fake.chmod(0o700)
        with patch.dict(os.environ, ROMACS_LISP_DIR='/outer/lisp', ROMACS_RUNTIME_ROOT='/outer'):
            self.invoke(binary=fake)
        self.assertEqual([json.loads(line) for line in record.read_text().splitlines()],
                         [[str(ROOT), str(ROOT / 'lisp')]] * 2)

    def test_list_finds_packages_and_library_patterns(self):
        result = subprocess.run([sys.executable, '-IB', 'tools/test-ert', '--list'], cwd=ROOT,
                                capture_output=True, text=True, check=True)
        names = result.stdout.splitlines()
        self.assertEqual(names, sorted(set(names)))
        self.assertTrue({'gnosis', 'romacs-agent-log-attach'} <= set(names))

    def test_unknown_module_and_budget_refuse(self):
        select = runpy.run_path(str(ROOT / 'tools/test-ert'))
        self.assertEqual(select['module_suites']('unknown-module', select['directories'](ROOT)), [])
        for timeout in ['0', 'nan', 'inf']:
            self.assertNotEqual(self.invoke('--timeout', timeout).returncode, 0)

    def test_no_ceiling_on_a_file_timeout(self):
        result = self.invoke('--timeout', '3600', '--selector', 'fixture-pass')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn('timeout=3600s', result.stdout)

    def test_default_selector_leaves_out_expensive_and_unstable(self):
        self.fixture.write_text("""(require 'ert)
(ert-deftest fixture-plain () (should t))
(ert-deftest fixture-expensive () :tags '(:expensive-test) (should nil))
(ert-deftest fixture-unstable () :tags '(:unstable) (should nil))
""")
        env = dict(os.environ, SELECTOR='', ROMACS_TEST_BINARY=str(self.binary))
        command = [sys.executable, str(ROOT / 'tools/test-ert'), '--file', str(self.fixture)]
        result = subprocess.run(command, cwd=ROOT, env=env, capture_output=True, text=True, timeout=20)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn('selected=1 started=1 completed=1 passed=1', result.stdout)

    def test_a_file_runs_in_its_private_home_not_the_source_tree(self):
        # A test that visits, locks or writes a relative file name must not
        # reach the tree another run is using.
        self.fixture.write_text(f"""(require 'ert)
(ert-deftest fixture-where ()
  (should (file-equal-p default-directory (getenv "HOME")))
  (should-not (file-in-directory-p default-directory {json.dumps(str(ROOT))})))
""")
        result = self.invoke('--selector', 'fixture-where')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn('selected=1 started=1 completed=1 passed=1', result.stdout)

    def test_each_file_runs_in_its_own_process(self):
        first = self.home / 'first.el'
        first.write_text("""(require 'ert)
(setq fixture-leak t)
(ert-deftest fixture-first () (should t))
""")
        self.fixture.write_text("""(require 'ert)
(ert-deftest fixture-second () (should-not (boundp 'fixture-leak)))
""")
        result = self.invoke('--file', str(first))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn('files=2 selected=2 started=2 completed=2 passed=2', result.stdout)

    def test_imported_tests_run_once_when_their_suite_is_selected(self):
        dependency = self.home / 'dependency.el'
        dependency.write_text("(require 'ert)\n(ert-deftest imported-test () (should t))\n")
        self.fixture.write_text(f"""(load {json.dumps(str(dependency))} nil t t)
(ert-deftest local-test () (should t))
""")
        for args in ((), ('--file', str(dependency))):
            for selector in ('t', 'nil', '()'):
                with self.subTest(args=args, selector=selector):
                    result = self.invoke(*args, '--selector', selector)
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                    self.assertIn('selected=2 started=2 completed=2 passed=2', result.stdout)

    def test_an_imported_failure_counts_once_in_its_defining_file(self):
        dependency = self.home / 'dependency.el'
        dependency.write_text("(require 'ert)\n(ert-deftest imported-fail () (should nil))\n")
        other = self.home / 'other.el'
        other.write_text("(require 'ert)\n(ert-deftest other-pass () (should t))\n")
        self.fixture.write_text(f"""(load {json.dumps(str(dependency))} nil t t)
(ert-deftest local-test () (should t))
""")
        result = self.invoke('--file', str(dependency), '--file', str(other))
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn('files=3 selected=3 started=3 completed=3 passed=2 failed=1', result.stdout)
        self.assertRegex(result.stdout, r'FAIL +\S*dependency\.el  0/1')
        self.assertRegex(result.stdout, r'PASS +\S*tests\.el  1/1')

    def test_every_file_shares_one_selector_and_inventory(self):
        runner = runpy.run_path(str(ROOT / 'tools/test-ert'))
        files = [self.home / f'{n}-tests.el' for n in range(600)]
        self.assertIsNone(runner['write_inventory'](files[:1], self.home))
        self.assertEqual(runner['suite_selector']('t', None), "'t")
        inventory = runner['write_inventory'](files, self.home)
        selector = runner['suite_selector']('t', inventory)
        self.assertNotIn(str(files[0]), selector)
        sizes = {len(runner['driver'](p, selector, inventory)) for p in files[:10]}
        self.assertEqual(len(sizes), 1)

    def test_run_has_a_short_private_runtime_directory_even_on_failure(self):
        deep = self.home / ('deep-' * 16)
        deep.mkdir()
        record = self.home / 'runtime'
        fake = self.home / 'runtime-host'
        fake.write_text(f'''#!{sys.executable}
import json, os, pathlib, stat
runtime = pathlib.Path(os.environ['XDG_RUNTIME_DIR'])
assert str(runtime) == os.environ['ROMACS_TEST_RUNTIME_ROOT']
with open({str(record)!r}, 'a') as runs:
    runs.write(json.dumps([str(runtime), stat.S_IMODE(runtime.stat().st_mode)]) + '\\n')
raise SystemExit(1)
''')
        fake.chmod(0o700)
        with patch.dict(os.environ, TMPDIR=str(deep), XDG_RUNTIME_DIR=str(deep)):
            result = self.invoke(binary=fake)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn('incomplete=1', result.stdout)
        world, suite = [json.loads(line) for line in record.read_text().splitlines()]
        self.assertEqual(world, suite)
        runtime, mode = Path(suite[0]), suite[1]
        parent = Path(f'/run/user/{os.getuid()}')
        self.assertIn(runtime.parent, (parent, Path('/tmp')))
        self.assertTrue(runtime.name.startswith('rte-'))
        self.assertEqual(mode, 0o700)
        self.assertFalse(runtime.exists())

    def test_runtime_directory_falls_back_when_run_user_is_read_only(self):
        runner = runpy.run_path(str(ROOT / 'tools/test-ert'))
        create = tempfile.TemporaryDirectory
        parent = f'/run/user/{os.getuid()}'

        def mkdir(*, prefix, dir):
            if str(dir) == parent:
                raise OSError(errno.EROFS, 'read-only file system', parent)
            return create(prefix=prefix, dir=dir)

        with patch.object(tempfile, 'TemporaryDirectory', side_effect=mkdir) as make:
            with runner['runtime_directory']() as name:
                runtime = Path(name)
                self.assertEqual(runtime.parent, Path('/tmp'))
                self.assertEqual(runtime.stat().st_mode & 0o777, 0o700)
        self.assertEqual([str(call.kwargs['dir']) for call in make.call_args_list], [parent, '/tmp'])
        self.assertFalse(runtime.exists())

    def test_interruption_reaps_running_hosts_and_cleans_runtime(self):
        for number, phase in ((signal.SIGTERM, 'suite'), (signal.SIGHUP, 'world')):
            with self.subTest(signal=number, phase=phase):
                self.interrupt_runner(number, phase)

    def interrupt_runner(self, number, phase):
        fake = self.home / f'waiting-{phase}'
        record = self.home / f'ready-{phase}'
        fake.write_text(f'''#!{sys.executable}
import json, os, pathlib, signal, subprocess, sys
if ('--world-build' in sys.argv) != ({phase!r} == 'world'):
    raise SystemExit(1)
runtime = pathlib.Path(os.environ['XDG_RUNTIME_DIR'])
(runtime / 'until-exit').touch()
child = subprocess.Popen(['sleep', '120'], start_new_session=True)
record = pathlib.Path({str(record)!r})
record.with_suffix('.new').write_text(json.dumps([str(runtime), os.environ['HOME'], os.getpid(), child.pid]))
record.with_suffix('.new').rename(record)
signal.pause()
''')
        fake.chmod(0o700)
        command = [sys.executable, str(ROOT / 'tools/test-ert'), '--file', str(self.fixture),
                   '--binary', str(fake), '--store', str(self.home / 'store'), '--timeout', '120']
        env = dict(os.environ, TMPDIR=str(self.home), XDG_RUNTIME_DIR=str(self.home))
        with subprocess.Popen(command, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                              env=env, start_new_session=True, text=True) as runner:
            try:
                deadline = time.monotonic() + 20
                while not record.exists() and runner.poll() is None and time.monotonic() < deadline:
                    time.sleep(0.01)
                self.assertTrue(record.exists(), f'{phase} host did not become ready')
                runtime, home, host, child = json.loads(record.read_text())
                self.assertTrue(Path(runtime).name.startswith('rte-'))
                self.assertTrue(Path(home).is_relative_to(self.home))
                self.addCleanup(shutil.rmtree, runtime, ignore_errors=True)
                self.addCleanup(shutil.rmtree, home, ignore_errors=True)
                self.assertTrue(Path(runtime, 'until-exit').is_file())
                runner.send_signal(number)
                output, _ = runner.communicate(timeout=15)
                self.assertFalse(Path(runtime).exists(), output)
                self.assertFalse(Path(home).exists(), output)
                for pid in (host, child):
                    self.assertFalse(Path(f'/proc/{pid}').exists(), output)
                self.assertEqual(runner.returncode, 128 + number, output)
            finally:
                if runner.poll() is None:
                    runner.kill()

    def test_socket_fixture_uses_runner_root_or_tmp(self):
        support = ROOT / 'test/romacs/lisp/romacs-test-socket.el'
        env = os.environ.copy()
        env.pop('XDG_RUNTIME_DIR', None)
        env.pop('ROMACS_TEST_RUNTIME_ROOT', None)
        owned = Path(self.enterContext(tempfile.TemporaryDirectory(prefix='rte-', dir='/tmp')))
        form = '''(let ((directory (romacs-test-socket-directory "rte-direct-")))
                     (unwind-protect
                         (princ (file-name-directory directory))
                       (delete-directory directory)))'''
        command = [self.binary, '-Q', '--batch', '-l', str(support), '--eval', form]
        roots = ((Path('/tmp'), {}), (owned, {'ROMACS_TEST_RUNTIME_ROOT': str(owned)}))
        for xdg in ({}, {'XDG_RUNTIME_DIR': str(self.home)}):
            for expected, runtime in roots:
                with self.subTest(root=expected, xdg=bool(xdg)):
                    try:
                        result = subprocess.run(command, env=env | xdg | runtime, capture_output=True,
                                                text=True, timeout=20)
                    except subprocess.TimeoutExpired as error:
                        self.fail(f'{error}\nstdout:\n{error.stdout!r}\nstderr:\n{error.stderr!r}')
                    output = f'stdout:\n{result.stdout}\nstderr:\n{result.stderr}'
                    self.assertEqual(result.returncode, 0, output)
                    self.assertEqual(Path(result.stdout), expected, output)

    def test_a_selector_that_empties_one_file_is_not_a_failure(self):
        other = self.home / 'other.el'
        other.write_text("""(require 'ert)
(ert-deftest other-pass () (should t))
""")
        result = self.invoke('--file', str(other), '--selector', '"^other-pass$"')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn('EMPTY', result.stdout)

    def test_default_covers_packages_and_loose_and_nested_editor_suites_once(self):
        runner = runpy.run_path(str(ROOT / 'tools/test-ert'))
        files = runner['all_suites']()
        self.assertEqual(len(files), len(set(files)))
        self.assertIn(ROOT / 'test/packages/gnosis/gnosis-test-demo.el', files)
        self.assertIn(ROOT / 'test/romacs/lisp/edit-loops-tests.el', files)
        self.assertIn(ROOT / 'test/romacs/lisp/mail/romacs-mail-tests.el', files)
        self.assertNotIn(ROOT / 'test/romacs/lisp/romacs-agent-test-stored.el', files)

    def test_package_selection_keeps_suites_and_leaves_support_to_require(self):
        select = runpy.run_path(str(ROOT / 'tools/test-ert'))
        evil = select['module_suites']('evil', select['directories'](ROOT))
        self.assertEqual([path.name for path in evil], ['evil-editing-tests.el'])
        names = {path.name for path in select['module_suites']('gnosis', select['directories'](ROOT))}
        self.assertIn('gnosis-test-agent-romacs.el', names)
        self.assertIn('gnosis-test-demo.el', names)
        self.assertFalse(names & {'gnosis-test-db.el', 'gnosis-test-helpers.el',
                                  'gnosis-test-schema-v8.el'})

    def test_the_tree_lisp_follows_the_host_and_other_directories_lead(self):
        runner = runpy.run_path(str(ROOT / 'tools/test-ert'))
        bases = runner['directories'](ROOT)
        external, suite = self.home / 'pkg', ROOT / 'test/packages/gnosis'
        switches = runner['load_switches']([*bases, external, suite])
        self.assertEqual(switches[0::2], ['-L'] * (len(bases) + 2))
        self.assertEqual(switches[1::2], [os.pathsep + str(d) for d in bases] + [str(external), str(suite)])
        self.assertIn(ROOT / 'lisp/elisp', bases, 'GNU-derived libraries share directories with Romacs\'s')

    def recording_host(self, builds):
        """A host that records each run's arguments, ROMACS_WORLD,
        ROMACS_COMPILED_LISP and ROMACS_WORLD_STORE, and on
        `--world-build` makes a world in its store when BUILDS."""
        fake, record = self.home / 'recording-host', self.home / 'runs'
        fake.write_text(f'''#!{sys.executable}
import json, os, pathlib, sys
with open({str(record)!r}, 'a') as runs:
    runs.write(json.dumps([sys.argv[1:], os.environ.get('ROMACS_WORLD'),
                           os.environ.get('ROMACS_COMPILED_LISP'),
                           os.environ.get('ROMACS_WORLD_STORE')]) + '\\n')
if {builds!r} and '--world-build' in sys.argv:
    (pathlib.Path(sys.argv[sys.argv.index('--world-store') + 1]) / 'w.rwi').write_text('')
''')
        fake.chmod(0o700)
        return fake, record

    def test_files_restore_the_world_the_run_prepares(self):
        fake, record = self.recording_host(builds=True)
        result = self.invoke('--compiled', binary=fake)
        self.assertIn('ERT batch world: prepared', result.stdout)
        (prepare, world, _, _), (run, run_world, compiled, run_store) = [
            json.loads(line) for line in record.read_text().splitlines()]
        store = prepare[prepare.index('--world-store') + 1]
        self.assertEqual(prepare[-2:], ['--world-build', '--batch'])
        self.assertEqual(run[:4], ['--world-store', store, '-Q', '--batch'])
        self.assertEqual((world, run_world), (None, None))
        self.assertEqual(run_store, store, 'a Romacs the test starts inherits the world store')
        self.assertEqual(compiled, 'on', 'files load compiled Lisp through the store')

    def test_runtime_root_is_implicit_for_local_builds_and_explicit_for_reused_hosts(self):
        runner = runpy.run_path(str(ROOT / 'tools/test-ert'))
        for binary, expected in [(ROOT / 'target/gate/romacs-vm-gui', None),
                                 (self.home / 'external', str(ROOT))]:
            with tempfile.TemporaryDirectory() as home, patch.dict(os.environ, {}, clear=True):
                env = runner['host_environment'](Path(home), home, binary, self.home)
                self.assertEqual(env.get('ROMACS_RUNTIME_ROOT'), expected)
                self.assertEqual(env['ROMACS_LISP_DIR'], str(ROOT / 'lisp'))

    def test_the_store_persists_for_the_next_run(self):
        # Artifacts are keyed by what they are computed from, so a later run,
        # or another build of the same sources, reuses what this one compiled.
        fake, record = self.recording_host(builds=True)
        self.invoke(binary=fake)
        self.invoke(binary=fake)
        prepares = [json.loads(line)[0] for line in record.read_text().splitlines() if '--world-build' in line]
        stores = {argv[argv.index('--world-store') + 1] for argv in prepares}
        self.assertEqual(stores, {str(self.home / 'store' / 'worlds')})
        self.assertTrue((self.home / 'store' / 'worlds').is_dir(), 'the store outlives the run')
        fake.unlink()
        record.unlink()
        fake, record = self.recording_host(builds=True)
        self.invoke(binary=fake)
        _, (_, _, compiled, _) = [json.loads(line) for line in record.read_text().splitlines()]
        self.assertEqual(compiled, 'off', 'files load source unless asked to load compiled Lisp')

    def test_files_boot_from_source_when_no_world_is_built(self):
        fake, record = self.recording_host(builds=False)
        with patch.dict(os.environ, ROMACS_WORLD_STORE=str(self.home / 'outer')):
            result = self.invoke(binary=fake)
        self.assertIn('ERT batch world: none', result.stdout)
        _, (run, run_world, compiled, run_store) = [json.loads(line) for line in record.read_text().splitlines()]
        self.assertEqual(run[:2], ['-Q', '--batch'])
        self.assertEqual((run_world, compiled, run_store), ('off', 'off', None),
                         'no store, none inherited from the runner')

    def test_timeout_kills_the_process_group(self):
        fake = self.home / 'hanging-host'
        pidfile = self.home / 'child.pid'
        fake.write_text(f'''#!{sys.executable}
import pathlib, subprocess, time
child = subprocess.Popen(["sleep", "30"])
pathlib.Path({str(pidfile)!r}).write_text(str(child.pid))
time.sleep(30)
''')
        fake.chmod(0o700)
        started = time.monotonic()
        result = self.invoke('--timeout', '1', binary=fake)
        self.assertNotEqual(result.returncode, 0)
        self.assertLess(time.monotonic() - started, 5)
        self.assertTrue(pidfile.is_file())
        pid = int(pidfile.read_text())
        state = Path(f'/proc/{pid}/stat')
        if state.exists():
            self.assertEqual(state.read_text().split()[2], 'Z')
        else:
            with self.assertRaises(ProcessLookupError):
                os.kill(pid, signal.SIGCONT)


if __name__ == '__main__':
    unittest.main()
