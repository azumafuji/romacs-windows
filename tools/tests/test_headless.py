#!/usr/bin/env python3
"""Unit tests for tools/lib/headless.py, headless_mcp.py and tools/romacs-headless."""
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import threading
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools/lib'))
import headless as hl  # noqa: E402
from headless_mcp import McpError, UnixMcpClient, count_paints, wait_for_paint  # noqa: E402

CLI = ROOT / 'tools/romacs-headless'


class HeadlessPureTests(unittest.TestCase):
    def test_validate_session_id_and_theme(self):
        self.assertEqual(hl.validate_session_id('ui-1.test_a'), 'ui-1.test_a')
        for bad in ('', '-dash', '../escape', 'has space', 'a' * 33, 'x;echo'):
            with self.assertRaises(ValueError):
                hl.validate_session_id(bad)
        self.assertEqual(hl.validate_theme("'omarchy-matte-black"), 'omarchy-matte-black')
        for bad in ('', 'a b', '(kill-emacs)'):
            with self.assertRaises(ValueError):
                hl.validate_theme(bad)

    def test_parse_size_and_wlr_env(self):
        self.assertEqual(hl.parse_size('1400x900'), (1400, 900))
        for bad in ('1400', '100x100', '9000x9000', '1400xabc'):
            with self.assertRaises(ValueError):
                hl.parse_size(bad)
        self.assertEqual(hl.parse_wlr_env('WLR_RENDERER=gles2 FOO=1'), (('WLR_RENDERER', 'gles2'), ('FOO', '1')))
        with self.assertRaises(ValueError):
            hl.parse_wlr_env('NOEQUALS')

    def test_socket_budget_rejects_overlong_runtime_dir(self):
        with self.assertRaises(ValueError):
            hl.build_paths('abc', Path('/' + 'x' * 90), Path('/tmp/state'))
        paths = hl.build_paths('ui1', Path('/run/user/1000'), Path('/tmp/state'))
        self.assertEqual(paths.socket_path, Path('/run/user/1000/rh-ui1/romacs/h/server.sock'))
        self.assertEqual(paths.home_dir, Path('/tmp/state/ui1/home'))

    def test_base_env_is_allowlisted_and_handles_gpu(self):
        poisoned = {
            'PATH': '/usr/bin',
            'DISPLAY': ':0',
            'WAYLAND_DISPLAY': 'wayland-1',
            'ROMACS_LISP_DIR': '/wrong/lisp',
            'ROMACS_COMPILED_LISP': 'off',
            'ROMACS_SERVER': 'live',
            'ROMACS_GATE_FONTCONFIG': '/etc/gate-fonts.conf',
        }
        pixman = hl.build_base_env(
            Path('/s/home'), Path('/r/rh-1'), Path('/s/tmp'), Path('/tools'),
            gpu=False, host_env=poisoned, runtime_root=Path('/wt'),
        )
        self.assertNotIn('DISPLAY', pixman)
        self.assertNotIn('WAYLAND_DISPLAY', pixman)
        self.assertNotIn('ROMACS_LISP_DIR', pixman)
        self.assertNotIn('ROMACS_SERVER', pixman)
        self.assertEqual(pixman['WLR_RENDERER'], 'pixman')
        self.assertEqual(pixman['WGPU_BACKEND'], 'gl')
        self.assertEqual(pixman['FONTCONFIG_FILE'], '/etc/gate-fonts.conf')
        self.assertEqual(pixman['ROMACS_RUNTIME_ROOT'], '/wt')

        gpu_env = hl.build_base_env(
            Path('/s/home'), Path('/r/rh-1'), Path('/s/tmp'), Path('/tools'),
            gpu=True, host_fonts=True, host_env=poisoned, no_world=True, nix_mesa=Path('/nix/mesa'),
        )
        self.assertEqual(gpu_env['WLR_RENDERER'], 'gles2')
        self.assertNotIn('WGPU_BACKEND', gpu_env)
        self.assertNotIn('FONTCONFIG_FILE', gpu_env)
        self.assertEqual(gpu_env['ROMACS_WORLD'], 'off')
        self.assertEqual(gpu_env['__EGL_VENDOR_LIBRARY_FILENAMES'], '/nix/mesa/share/glvnd/egl_vendor.d/50_mesa.json')
        self.assertEqual(gpu_env['GBM_BACKENDS_PATH'], '/nix/mesa/lib/gbm')

    def test_systemd_argv_never_unsets_vars_that_setenv_sets(self):
        paths = hl.build_paths('s1', Path('/run/user/1000'), Path('/tmp/st'))
        env = hl.build_base_env(paths.home_dir, paths.runtime_dir, paths.tmp_dir, Path('/tools'),
                                runtime_root=Path('/wt'))
        argv = hl.build_systemd_argv('romacs-headless-s1.service', paths, Path('/tools'), env, 1800)
        unset_arg = next(a for a in argv if a.startswith('--property=UnsetEnvironment='))
        unset_names = set(unset_arg.split('=', 2)[2].split())
        set_names = {a.split('=', 2)[1] for a in argv if a.startswith('--setenv=')}
        self.assertFalse(unset_names & set_names)
        self.assertIn('DISPLAY', unset_names)
        self.assertIn('WAYLAND_DISPLAY', unset_names)
        self.assertIn('ROMACS_LISP_DIR', unset_names)
        self.assertIn('ROMACS_RUNTIME_ROOT', set_names)
        self.assertEqual(argv[-6:], ['--', '/tools/labwc', '-C', str(paths.labwc_dir), '-S', str(paths.launch_script)])
        spaced = hl.build_paths('s1', Path('/run/user/1000'), Path('/tmp/review cache'))
        spaced_argv = hl.build_systemd_argv('romacs-headless-s1.service', spaced, Path('/tools'), env, 1800)
        self.assertEqual(spaced_argv[-1], "'/tmp/review cache/s1/launch.sh'")

    def test_resolve_binary_beside_installed_launcher(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            launcher = home / '.local/bin/romacs'
            launcher.parent.mkdir(parents=True)
            binary = home / 'release/bin/romacs-vm-gui'
            binary.parent.mkdir(parents=True)
            binary.touch()
            binary.with_name('romacs').touch()
            launcher.symlink_to(binary.with_name('romacs'))
            self.assertEqual(hl.resolve_binary(None, {'HOME': tmp, 'PATH': ''}, None), (binary, None))

    def test_installed_bin_asks_a_wrapper_for_its_runtime(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            launcher = root / 'romacs'
            launcher.write_text('#!/bin/sh\n[ "$2" = --batch ] || exit 1\necho "$HOME/release/bin/"\n')
            launcher.chmod(0o755)
            directory = root / 'release/bin'
            directory.mkdir(parents=True)
            (directory / 'romacs-vm-gui').touch()
            self.assertEqual(hl.installed_bin({'HOME': tmp, 'PATH': tmp}), directory)

    def test_resolve_runtime_root_allows_local_cargo_binary(self):
        with tempfile.TemporaryDirectory() as tmp:
            cargo_bin = Path(tmp) / 'target/gate/romacs-vm-gui'
            cargo_bin.parent.mkdir(parents=True)
            cargo_bin.write_text('')
            self.assertEqual(hl.resolve_runtime_root(cargo_bin, None), (None, ()))

    def test_init_elisp_and_launch_script(self):
        paths = hl.build_paths('t1', Path('/run/user/1000'), Path('/tmp/st'))
        spec = hl.HeadlessSpec(
            session_id='t1', binary=Path('/bin/romacs-vm-gui'), binary_commit='abc123',
            runtime_root=Path('/wt'), worktree=Path('/wt'), world_store=Path('/cache/worlds'),
            tools_dir=Path('/tools'), size=(1600, 1000), scale=2.0, gpu=False, wlr_env=(),
            host_fonts=False, init_file=Path('/tmp/my.el'), theme='default',
            eval_form='(+ 1 2)', visit_file=Path('/tmp/a.el'), cwd=Path('/tmp/cwd'),
            ttl=900, owner='agent-1', keep=False, no_world=False, blink=False,
        )
        init = hl.build_init_elisp(spec)
        self.assertIn('(blink-cursor-mode -1)', init)
        self.assertIn('(romacs-mcp-enable-session-tools)', init)
        self.assertIn('(romacs-mcp-enable-editor-tools)', init)
        self.assertIn('(romacs-server-start "h")', init)
        self.assertIn("(load-theme 'default t)", init)
        self.assertNotIn('find-file', init)
        self.assertNotIn('romacs-defaults-mode -1', init)

        script = hl.build_launch_script(paths, spec)
        self.assertIn('3200x2000', script)
        self.assertIn('--scale 2', script)
        self.assertIn('--world-store /cache/worlds', script)
        self.assertIn('exec /bin/romacs-vm-gui --loadup --world-store /cache/worlds /tmp/a.el', script)

    def test_wtype_groups_translates_kbd_chords(self):
        self.assertEqual(
            hl.wtype_groups('C-x M-f M-- RET <backtab> <f3> --help - abc'),
            [
                ['-M', 'ctrl', 'x', '-m', 'ctrl'],
                ['-M', 'alt', 'f', '-m', 'alt'],
                ['-M', 'alt', '-k', 'minus', '-m', 'alt'],
                ['-k', 'Return'],
                ['-M', 'shift', '-k', 'Tab', '-m', 'shift'],
                ['-k', 'F3'],
                ['--', '--help'],
                ['-k', 'minus'],
                ['abc'],
            ],
        )
        with self.assertRaises(ValueError):
            hl.wtype_groups('<unknown-key>')


class UnixMcpClientTests(unittest.TestCase):
    def test_unix_mcp_roundtrip_and_auto_instance(self):
        with tempfile.TemporaryDirectory(prefix='hmcp-') as tmp:
            sock_path = Path(tmp) / 'server.sock'
            server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            server.bind(str(sock_path))
            server.listen(1)
            received = []

            def serve():
                conn, _ = server.accept()
                with conn, conn.makefile('rwb') as stream:
                    for raw in stream:
                        msg = json.loads(raw.decode('utf-8'))
                        received.append(msg)
                        if 'id' not in msg:
                            continue
                        method = msg['method']
                        if method == 'initialize':
                            res = {'protocolVersion': '2025-11-25', 'serverInfo': {'name': 'fake'}}
                        elif method == 'tools/list':
                            res = {'tools': [
                                {'name': 'romacs_identity', 'inputSchema': {'properties': {}}},
                                {'name': 'romacs_eval', 'inputSchema': {'properties': {'instance': {}, 'code': {}}}},
                                {'name': 'romacs_observe', 'inputSchema': {'properties': {'instance': {}}}},
                                {'name': 'fail_tool', 'inputSchema': {'properties': {}}},
                            ]}
                        elif method == 'tools/call':
                            name = msg['params']['name']
                            if name == 'romacs_identity':
                                res = {'content': [{'type': 'text', 'text': json.dumps({'instance': 'inst-42'})}],
                                       'isError': False}
                            elif name == 'romacs_eval':
                                res = {'content': [{'type': 'text', 'text': '3'}], 'isError': False}
                            elif name == 'romacs_observe':
                                res = {'content': [{'type': 'text', 'text': json.dumps({'buf': '*scratch*'})}],
                                       'isError': False}
                            else:
                                res = {'content': [{'type': 'text', 'text': 'boom'}], 'isError': True}
                        stream.write((json.dumps({'jsonrpc': '2.0', 'id': msg['id'], 'result': res}) + '\n').encode())
                        stream.flush()
                server.close()

            thread = threading.Thread(target=serve, daemon=True)
            thread.start()
            with UnixMcpClient(sock_path) as mcp:
                self.assertEqual(mcp.call('romacs_eval', {'code': '(+ 1 2)'}), '3')
                self.assertEqual(mcp.call('romacs_observe', {}), {'buf': '*scratch*'})
                with self.assertRaises(McpError):
                    mcp.call('fail_tool', {})
            thread.join(timeout=5)
            eval_req = next(m for m in received if m.get('method') == 'tools/call'
                            and m['params']['name'] == 'romacs_eval')
            self.assertEqual(eval_req['params']['arguments']['instance'], 'inst-42')

    def test_count_and_wait_for_paint_ignores_submitted_and_times_out(self):
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp) / 'editor.log'
            self.assertEqual(count_paints(log), 0)
            log.write_text('{"diagnostic":"paint","presentation":1}\n{"diagnostic":"paint-submitted","presentation":2}\n')
            self.assertEqual(count_paints(log), 1)
            with self.assertRaises(TimeoutError):
                wait_for_paint(log, 1, timeout=0.05)


class CliContractTests(unittest.TestCase):
    def test_dry_run_and_validation_exit_codes(self):
        with tempfile.TemporaryDirectory(prefix='hcli-') as tmp:
            root = Path(tmp)
            tools = root / 'tools'
            tools.mkdir()
            (tools / 'labwc').write_text('#!/bin/sh\n')
            binary = root / 'romacs-vm-gui'
            binary.write_text('#!/bin/sh\n')
            wt = root / 'wt'
            (wt / 'lisp').mkdir(parents=True)
            (wt / 'lisp/bundled.json').write_text('{}')
            env = {
                'PATH': os.environ.get('PATH', '/usr/bin:/bin'),
                'HOME': str(root / 'home'),
                'XDG_RUNTIME_DIR': str(root / 'run'),
                'XDG_CACHE_HOME': str(root / 'cache'),
            }
            done = subprocess.run(
                [sys.executable, '-B', str(CLI), 'start', '--dry-run', '--id', 'demo1',
                 '--binary', str(binary), '--worktree', str(wt), '--tools', str(tools), '--gpu'],
                env=env, capture_output=True, text=True, check=False,
            )
            self.assertEqual(done.returncode, 0, done.stderr)
            payload = json.loads(done.stdout)
            self.assertTrue(payload['dryRun'])
            self.assertEqual(payload['id'], 'demo1')
            self.assertEqual(payload['renderer'], 'gles2')
            self.assertFalse((root / 'cache/romacs-headless/demo1').exists())

            missing_id = subprocess.run(
                [sys.executable, '-B', str(CLI), 'eval', '(+ 1 2)'],
                env=env, capture_output=True, text=True, check=False,
            )
            self.assertEqual(missing_id.returncode, 2)
            self.assertEqual(missing_id.stdout, '')
            self.assertIn('session id required', missing_id.stderr)

            bad_all = subprocess.run(
                [sys.executable, '-B', str(CLI), 'stop', '--all'],
                env=env, capture_output=True, text=True, check=False,
            )
            self.assertEqual(bad_all.returncode, 2)

            # list must stay strictly read-only when a session is inactive, and stop must
            # not delete files if systemctl fails.
            fake_bin = root / 'fake-bin'
            fake_bin.mkdir()
            fake_systemctl = fake_bin / 'systemctl'
            fake_systemctl.write_text('#!/bin/sh\nif [ "$2" = "show" ]; then echo inactive; exit 0; fi\nexit 1\n')
            fake_systemctl.chmod(0o755)
            stale_dir = root / 'cache/romacs-headless/expired1'
            stale_dir.mkdir(parents=True)
            (stale_dir / 'meta.json').write_text(json.dumps({
                'id': 'expired1', 'unit': 'romacs-headless-expired1.service',
                'runtimeDir': str(root / 'run/rh-expired1'), 'stateDir': str(stale_dir), 'keep': False,
            }))
            (stale_dir / 'editor.log').write_text('kept\n')
            listed = subprocess.run(
                [sys.executable, '-B', str(CLI), 'list'],
                env={**env, 'PATH': f'{fake_bin}:{env["PATH"]}'}, capture_output=True, text=True, check=False,
            )
            self.assertEqual(listed.returncode, 0, listed.stderr)
            self.assertEqual(json.loads(listed.stdout), {'sessions': []})
            self.assertTrue((stale_dir / 'editor.log').is_file())

            fake_systemctl.write_text('#!/bin/sh\nif [ "$2" = "show" ]; then echo deactivating; exit 0; fi\necho still-stopping >&2; exit 1\n')
            failed_stop = subprocess.run(
                [sys.executable, '-B', str(CLI), 'stop', '--id', 'expired1'],
                env={**env, 'PATH': f'{fake_bin}:{env["PATH"]}'}, capture_output=True, text=True, check=False,
            )
            self.assertEqual(failed_stop.returncode, 1)
            self.assertTrue((stale_dir / 'editor.log').is_file())


if __name__ == '__main__':
    unittest.main()
