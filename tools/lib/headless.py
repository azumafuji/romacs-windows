"""Shared headless Wayland compositor and private Romacs session core.

Pure helpers build isolated paths, allowlisted environments, labwc launch
scripts, init files, systemd-run invocations and wtype key sequences.
Effectful helpers at the bottom start private compositors, take screenshots
and stack contact sheets; both `tools/romacs-headless` and the GUI live
harnesses share them.
"""
from dataclasses import dataclass
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import time

import lisp_layout

DEFAULT_TOOLS = '/nix/store/klrgwbvpwd7napzdhacw1nhj8xmpbpdc-romacs-gate-headless-tools/bin'
DEFAULT_SIZE = (1400, 900)
DEFAULT_TTL = 1800
SERVER_NAME = 'h'
SOCKET_PATH_MAX = 107
UNIT_PREFIX = 'romacs-headless-'
VALID_ID = re.compile(r'^[A-Za-z0-9][A-Za-z0-9_.-]{0,31}$')
VALID_THEME = re.compile(r'^[A-Za-z0-9][A-Za-z0-9_.-]*$')

RC_XML = (
    '<?xml version="1.0"?>\n'
    '<labwc_config><core><gap>0</gap></core>\n'
    '<windowRules><windowRule identifier="*" serverDecoration="no">'
    '<action name="Maximize"/></windowRule></windowRules>\n'
    '</labwc_config>\n'
)

# Variables systemd --user may hold in its manager environment that would leak
# the owner's desktop, Lisp tree or server settings into a private session.
UNSET_ENV = (
    'DISPLAY', 'WAYLAND_DISPLAY', 'ROMACS_LISP_DIR', 'ROMACS_COMPILED_LISP',
    'ROMACS_SERVER', 'ROMACS_BUILD_WATCH', 'ROMACS_USAGE_LOG', 'ROMACS_WORLD',
    'ROMACS_RUNTIME_ROOT', 'RUST_MIN_STACK', 'WGPU_BACKEND',
)

WTYPE_KEYS = {
    'RET': 'Return', 'TAB': 'Tab', 'SPC': 'space', 'DEL': 'BackSpace',
    'ESC': 'Escape', 'up': 'Up', 'down': 'Down', 'left': 'Left', 'right': 'Right',
    'home': 'Home', 'end': 'End', 'prior': 'Prior', 'next': 'Next', 'tab': 'Tab',
    'return': 'Return', 'backspace': 'BackSpace', 'delete': 'Delete',
    'escape': 'Escape', 'backtab': 'Tab', 'insert': 'Insert', 'space': 'space',
    'pageup': 'Prior', 'pagedown': 'Next', 'kp-enter': 'KP_Enter', '-': 'minus',
    **{f'f{n}': f'F{n}' for n in range(1, 25)},
}
WTYPE_MODS = {'C': 'ctrl', 'M': 'alt', 'S': 'shift', 's': 'logo'}


@dataclass(frozen=True)
class SessionPaths:
    runtime_dir: Path
    state_dir: Path
    home_dir: Path
    work_dir: Path
    shots_dir: Path
    labwc_dir: Path
    tmp_dir: Path
    socket_path: Path
    editor_log: Path
    compositor_log: Path
    meta_file: Path
    launch_script: Path


@dataclass(frozen=True)
class HeadlessSpec:
    session_id: str
    binary: Path
    binary_commit: str | None
    runtime_root: Path | None
    worktree: Path | None
    world_store: Path
    tools_dir: Path
    size: tuple[int, int]
    scale: float
    gpu: bool
    wlr_env: tuple[tuple[str, str], ...]
    host_fonts: bool
    init_file: Path | None
    theme: str | None
    eval_form: str | None
    visit_file: Path | None
    cwd: Path | None
    ttl: int
    owner: str | None
    keep: bool
    no_world: bool
    blink: bool


def validate_session_id(session_id: str) -> str:
    if not VALID_ID.fullmatch(session_id):
        raise ValueError(f'invalid session id {session_id!r}: use 1-32 [A-Za-z0-9_.-], starting alphanumeric')
    return session_id


def validate_theme(theme: str) -> str:
    name = theme.strip().lstrip("'")
    if not VALID_THEME.fullmatch(name):
        raise ValueError(f'invalid theme name {theme!r}')
    return name


def parse_size(text: str) -> tuple[int, int]:
    match = re.fullmatch(r'(\d+)x(\d+)', text.strip())
    if not match:
        raise ValueError(f'invalid size {text!r}: expected WIDTHxHEIGHT (e.g. 1400x900)')
    width, height = int(match[1]), int(match[2])
    if width < 200 or height < 150 or width > 7680 or height > 4320:
        raise ValueError(f'size {width}x{height} out of bounds (200x150..7680x4320)')
    return width, height


def parse_wlr_env(raw: str | None) -> tuple[tuple[str, str], ...]:
    if not raw:
        return ()
    pairs = []
    for item in raw.split():
        if '=' not in item:
            raise ValueError(f'invalid ROMACS_HARNESS_WLR_ENV entry {item!r}: expected KEY=VALUE')
        key, value = item.split('=', 1)
        pairs.append((key, value))
    return tuple(pairs)


def session_unit(session_id: str) -> str:
    return f'{UNIT_PREFIX}{validate_session_id(session_id)}.service'


def host_runtime_root(env: dict[str, str]) -> Path:
    return Path(env.get('XDG_RUNTIME_DIR') or f'/run/user/{os.getuid()}')


def host_cache_root(env: dict[str, str]) -> Path:
    if env.get('XDG_CACHE_HOME'):
        return Path(env['XDG_CACHE_HOME'])
    return Path(env.get('HOME') or str(Path.home())) / '.cache'


def check_socket_budget(socket_path: Path) -> None:
    # Account for both server.sock and the sibling inspect endpoint Romacs opens.
    inspect_path = socket_path.with_name('inspect.sock')
    longest = max(len(os.fsencode(str(socket_path))), len(os.fsencode(str(inspect_path))))
    if longest > SOCKET_PATH_MAX:
        raise ValueError(f'socket path exceeds {SOCKET_PATH_MAX} bytes ({longest}): {socket_path}')


def build_paths(session_id: str, runtime_base: Path, state_base: Path) -> SessionPaths:
    validate_session_id(session_id)
    runtime_dir = runtime_base / f'rh-{session_id}'
    state_dir = state_base / session_id
    socket_path = runtime_dir / 'romacs' / SERVER_NAME / 'server.sock'
    check_socket_budget(socket_path)
    return SessionPaths(
        runtime_dir=runtime_dir,
        state_dir=state_dir,
        home_dir=state_dir / 'home',
        work_dir=state_dir / 'work',
        shots_dir=state_dir / 'shots',
        labwc_dir=state_dir / 'labwc',
        tmp_dir=state_dir / 'tmp',
        socket_path=socket_path,
        editor_log=state_dir / 'editor.log',
        compositor_log=state_dir / 'compositor.log',
        meta_file=state_dir / 'meta.json',
        launch_script=state_dir / 'launch.sh',
    )


def resolve_tools(explicit: str | None, env: dict[str, str]) -> Path:
    candidates = [explicit, env.get('ROMACS_HEADLESS_TOOLS'), DEFAULT_TOOLS]
    for candidate in candidates:
        if candidate and (Path(candidate) / 'labwc').is_file():
            return Path(candidate)
    found = shutil.which('labwc', path=env.get('PATH', ''))
    if found:
        return Path(found).parent
    raise FileNotFoundError(
        'headless tools (labwc, wlr-randr, wtype, grim) not found; set ROMACS_HEADLESS_TOOLS or --tools'
    )


def read_build_commit(binary: Path) -> str | None:
    for parent in (binary.parent, binary.parent.parent):
        meta = parent / 'build.json'
        if meta.is_file():
            try:
                return json.loads(meta.read_text()).get('commit')
            except (OSError, ValueError):
                return None
    return None


def installed_bin(env: dict[str, str]) -> Path:
    """Locate the installed editor through a launcher symlink or shell wrapper."""
    home = Path(env.get('HOME') or Path.home())
    launcher = Path(shutil.which('romacs', path=env.get('PATH', '')) or home / '.local/bin/romacs')
    directory = launcher.resolve().parent
    if not (directory / 'romacs-vm-gui').is_file() and os.access(launcher, os.X_OK):
        try:
            path = subprocess.check_output(
                [launcher, '-Q', '--batch', '--eval', '(princ invocation-directory)'],
                env=env, text=True, timeout=30).strip()
            if Path(path).is_absolute() and (Path(path) / 'romacs-vm-gui').is_file():
                return Path(path)
        except (OSError, subprocess.SubprocessError):
            pass
    return directory


def resolve_binary(explicit: str | None, env: dict[str, str], repo_root: Path | None) -> tuple[Path, str | None]:
    if explicit:
        path = Path(explicit).expanduser().resolve()
        if not path.is_file():
            raise FileNotFoundError(f'Romacs binary not found: {path}')
        return path, read_build_commit(path)
    if env.get('ROMACS_HEADLESS_BINARY'):
        path = Path(env['ROMACS_HEADLESS_BINARY']).expanduser().resolve()
        if not path.is_file():
            raise FileNotFoundError(f'ROMACS_HEADLESS_BINARY not found: {path}')
        return path, read_build_commit(path)
    candidates = [installed_bin(env) / 'romacs-vm-gui']
    if repo_root is not None:
        candidates += [repo_root / 'target/release/romacs-vm-gui', repo_root / 'target/gate/romacs-vm-gui']
    for candidate in candidates:
        if candidate.exists():
            resolved = candidate.resolve()
            return resolved, read_build_commit(resolved)
    raise FileNotFoundError('no romacs-vm-gui binary found; pass --binary or install Romacs')


def resolve_runtime_root(binary: Path, worktree: Path | None) -> tuple[Path | None, tuple[str, ...]]:
    warnings: list[str] = []
    if worktree is not None:
        root = worktree.expanduser().resolve()
        if not (root / lisp_layout.LAYOUT).is_file():
            raise FileNotFoundError(f'worktree has no {lisp_layout.LAYOUT}: {root}')
        if _worktree_touches_vm_lisp(root):
            warnings.append('worktree modifies lisp/vm/; installed binary may diverge from VM primitives')
        return root, tuple(warnings)
    for base in (binary.parent, binary.parent.parent):
        if (base / 'share/romacs' / lisp_layout.LAYOUT).is_file():
            return base / 'share/romacs', ()
        if (base / lisp_layout.LAYOUT).is_file():
            return base, ()
    # Local Cargo builds (e.g. target/gate/romacs-vm-gui) resolve their own checkout natively.
    return None, ()


def _worktree_touches_vm_lisp(root: Path) -> bool:
    try:
        out = subprocess.run(
            ['git', '-C', str(root), 'status', '--porcelain', '--', 'lisp/vm'],
            capture_output=True, text=True, timeout=5, check=False,
        )
        if out.returncode == 0 and out.stdout.strip():
            return True
        diff = subprocess.run(
            ['git', '-C', str(root), 'diff', '--name-only', 'beta...HEAD', '--', 'lisp/vm'],
            capture_output=True, text=True, timeout=5, check=False,
        )
        return diff.returncode == 0 and bool(diff.stdout.strip())
    except OSError:
        return False


def resolve_nix_mesa(tools_dir: Path, env: dict[str, str]) -> Path | None:
    """Locate Nix Mesa for a Nix-packaged labwc so WLR_RENDERER=gles2 initializes EGL."""
    if env.get('ROMACS_DISPLAY_MESA'):
        path = Path(env['ROMACS_DISPLAY_MESA']).expanduser().resolve()
        if (path / 'share/glvnd/egl_vendor.d/50_mesa.json').is_file():
            return path
    labwc = (tools_dir / 'labwc').resolve()
    if not str(labwc).startswith('/nix/store/'):
        return None
    matches = sorted(Path('/nix/store').glob('*-mesa-*/share/glvnd/egl_vendor.d/50_mesa.json'))
    return matches[-1].parents[3] if matches else None


def _apply_renderer_env(env: dict[str, str], gpu: bool, wlr_env: tuple[tuple[str, str], ...],
                        nix_mesa: Path | None) -> None:
    if not gpu and not wlr_env:
        # Pixman presents no Vulkan surface; skipping Vulkan probing saves ~250ms per launch.
        env['WGPU_BACKEND'] = 'gl'
    if gpu and nix_mesa is not None:
        env.update(
            __EGL_VENDOR_LIBRARY_FILENAMES=str(nix_mesa / 'share/glvnd/egl_vendor.d/50_mesa.json'),
            GBM_BACKENDS_PATH=str(nix_mesa / 'lib/gbm'),
            LIBGL_DRIVERS_PATH=str(nix_mesa / 'lib/dri'),
        )
    for key, value in wlr_env:
        env[key] = value
    if wlr_env and env.get('WLR_RENDERER') != 'pixman':
        env.pop('WGPU_BACKEND', None)


def build_base_env(
    home_dir: Path,
    runtime_dir: Path,
    tmp_dir: Path,
    tools_dir: Path,
    *,
    gpu: bool = False,
    wlr_env: tuple[tuple[str, str], ...] = (),
    host_fonts: bool = False,
    host_env: dict[str, str] | None = None,
    runtime_root: Path | None = None,
    no_world: bool = False,
    nix_mesa: Path | None = None,
) -> dict[str, str]:
    """Allowlisted headless environment; never inherits DISPLAY or WAYLAND_DISPLAY."""
    source = host_env if host_env is not None else dict(os.environ)
    env = {
        'PATH': f'{tools_dir}:{source.get("PATH", "/usr/local/bin:/usr/bin:/bin")}',
        'HOME': str(home_dir), 'LANG': 'C.UTF-8', 'XDG_RUNTIME_DIR': str(runtime_dir),
        'XDG_CONFIG_HOME': str(home_dir / '.config'), 'XDG_CACHE_HOME': str(home_dir / '.cache'),
        'XDG_DATA_HOME': str(home_dir / '.local/share'), 'XDG_STATE_HOME': str(home_dir / '.local/state'),
        'TMPDIR': str(tmp_dir), 'WLR_BACKENDS': 'headless', 'WLR_HEADLESS_OUTPUTS': '1',
        'WLR_LIBINPUT_NO_DEVICES': '1', 'LIBSEAT_BACKEND': 'noop',
        'WLR_RENDERER': 'gles2' if gpu else 'pixman', 'ROMACS_DIAGNOSTICS': '1',
        'GSETTINGS_BACKEND': 'memory', 'DBUS_SESSION_BUS_ADDRESS': 'unix:path=/nonexistent',
        'NO_AT_BRIDGE': '1', 'GDK_BACKEND': 'wayland',
    }
    _apply_renderer_env(env, gpu, wlr_env, nix_mesa)
    if not host_fonts and source.get('ROMACS_GATE_FONTCONFIG'):
        env['FONTCONFIG_FILE'] = source['ROMACS_GATE_FONTCONFIG']
    if runtime_root is not None:
        env['ROMACS_RUNTIME_ROOT'] = str(runtime_root)
    if no_world:
        env['ROMACS_WORLD'] = 'off'
    return env


def lisp_string(text: str) -> str:
    return json.dumps(text, ensure_ascii=False)


def build_init_elisp(spec: HeadlessSpec) -> str:
    """Private init keeping Romacs's shipped UI intact while exposing MCP."""
    lines = [
        ';; Generated by tools/romacs-headless -*- lexical-binding: t; -*-',
        '(defvar romacs-headless-init-errors nil)',
        '(defun romacs-headless--step (label fn)',
        '  (condition-case err (funcall fn)',
        '    (error (push (format "%s: %s" label (error-message-string err)) romacs-headless-init-errors))))',
    ]
    if not spec.blink:
        lines.append('(blink-cursor-mode -1)')
    lines += [
        "(require 'romacs-mcp)",
        "(require 'romacs-mcp-session)",
        "(require 'romacs-mcp-editor)",
        '(romacs-mcp-enable-session-tools)',
        '(romacs-mcp-enable-editor-tools)',
        f'(romacs-server-start {lisp_string(SERVER_NAME)})',
    ]
    if spec.init_file is not None:
        lines.append(f'(romacs-headless--step "init" (lambda () (load {lisp_string(str(spec.init_file))} nil t)))')
    if spec.theme is not None:
        theme_sym = validate_theme(spec.theme)
        lines.append(
            f'(romacs-headless--step "theme" (lambda () '
            f'(mapc #\'disable-theme custom-enabled-themes) '
            f'(load-theme \'{theme_sym} t)))'
        )
    if spec.eval_form is not None:
        lines.append(f'(romacs-headless--step "eval" (lambda () {spec.eval_form}))')
    return '\n'.join(lines) + '\n'


def build_editor_argv(spec: HeadlessSpec) -> list[str]:
    argv = [str(spec.binary), '--loadup']
    if not spec.no_world:
        argv += ['--world-store', str(spec.world_store)]
    if spec.visit_file is not None:
        argv.append(str(spec.visit_file))
    return argv


def build_launch_script(paths: SessionPaths, spec: HeadlessSpec) -> str:
    width, height = spec.size
    scale = f'{spec.scale:g}'
    mode = f'{round(width * spec.scale)}x{round(height * spec.scale)}'
    cwd = spec.cwd or paths.work_dir
    editor_cmd = ' '.join(shlex.quote(arg) for arg in build_editor_argv(spec))
    randr = shlex.quote(str(spec.tools_dir / 'wlr-randr'))
    wtype = shlex.quote(str(spec.tools_dir / 'wtype'))
    return (
        '#!/bin/sh\n'
        'set -eu\n'
        'unset DISPLAY ROMACS_LISP_DIR ROMACS_COMPILED_LISP ROMACS_SERVER '
        'ROMACS_BUILD_WATCH ROMACS_USAGE_LOG RUST_MIN_STACK '
        '__EGL_VENDOR_LIBRARY_FILENAMES GBM_BACKENDS_PATH LIBGL_DRIVERS_PATH\n'
        f'{randr} --output HEADLESS-1 --custom-mode {shlex.quote(mode)} --scale {shlex.quote(scale)}\n'
        f'{wtype} -s 86400000 -k Shift_L >/dev/null 2>&1 &\n'
        f'cd {shlex.quote(str(cwd))}\n'
        f'exec {editor_cmd} >>{shlex.quote(str(paths.editor_log))} 2>&1\n'
    )


def build_systemd_argv(unit: str, paths: SessionPaths, tools_dir: Path, env: dict[str, str], ttl: int) -> list[str]:
    unset_keys = [key for key in UNSET_ENV if key not in env]
    argv = [
        'systemd-run', '--user', '--collect', '--slice=romacs-build',
        '--expand-environment=no',
        f'--unit={unit}',
        f'--property=RuntimeMaxSec={ttl}',
        f'--property=StandardOutput=truncate:{paths.compositor_log}',
        '--property=StandardError=inherit',
    ]
    if unset_keys:
        argv.append(f'--property=UnsetEnvironment={" ".join(unset_keys)}')
    for key in sorted(env):
        argv.append(f'--setenv={key}={env[key]}')
    # labwc parses -S as a shell-style command string, so quote paths with spaces.
    argv += ['--', str(tools_dir / 'labwc'), '-C', str(paths.labwc_dir), '-S', shlex.quote(str(paths.launch_script))]
    return argv


def wtype_groups(keys: str) -> list[list[str]]:
    """Translate Emacs `kbd` notation into one `wtype` argv group per chord."""
    groups: list[list[str]] = []
    for token in keys.split():
        mods: list[str] = []
        while len(token) > 2 and token[1] == '-' and token[0] in WTYPE_MODS:
            mods.append(WTYPE_MODS[token[0]])
            token = token[2:]
        bracketed = token.startswith('<') and token.endswith('>')
        name = token[1:-1] if bracketed else token
        if name == 'backtab':
            mods.append('shift')
        key = ['-k', WTYPE_KEYS[name]] if name in WTYPE_KEYS else None
        if bracketed and key is None:
            raise ValueError(f'unsupported wtype key: <{name}>')
        if key is None and not mods:
            groups.append(['--', name] if name.startswith('-') else [name])
            continue
        if key is None and name.startswith('-'):
            raise ValueError(f'unsupported modified key: {token}')
        group: list[str] = []
        for mod in mods:
            group += ['-M', mod]
        group += key or [name]
        for mod in reversed(mods):
            group += ['-m', mod]
        groups.append(group)
    return groups


# --- effect shell ------------------------------------------------------------

def create_session_dirs(paths: SessionPaths, init_source: str, launch_source: str) -> None:
    for directory in (
        paths.runtime_dir, paths.state_dir, paths.home_dir, paths.work_dir,
        paths.shots_dir, paths.labwc_dir, paths.tmp_dir,
        paths.home_dir / '.config/romacs', paths.home_dir / '.cache',
        paths.home_dir / '.local/share', paths.home_dir / '.local/state',
    ):
        directory.mkdir(parents=True, exist_ok=True)
    paths.runtime_dir.chmod(0o700)
    paths.state_dir.chmod(0o700)
    (paths.labwc_dir / 'rc.xml').write_text(RC_XML, encoding='utf-8')
    (paths.home_dir / '.config/romacs/init.el').write_text(init_source, encoding='utf-8')
    paths.launch_script.write_text(launch_source, encoding='utf-8')
    paths.launch_script.chmod(0o700)


def write_json_atomic(path: Path, payload: dict) -> None:
    tmp = path.with_suffix(path.suffix + '.tmp')
    tmp.write_text(json.dumps(payload, indent=2, ensure_ascii=False) + '\n', encoding='utf-8')
    os.replace(tmp, path)


def find_wayland_display(runtime_dir: Path) -> str | None:
    for entry in sorted(runtime_dir.glob('wayland-*')):
        if entry.is_socket():
            return entry.name
    return None


def wait_until(predicate, timeout: float, what: str, interval: float = 0.05):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(interval)
    raise TimeoutError(f'timed out after {timeout:g}s waiting for {what}')


def _stop_proc(proc: subprocess.Popen) -> None:
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(5)
        except subprocess.TimeoutExpired:
            proc.kill()


def start_compositor(
    labwc_dir: Path,
    runtime_dir: Path,
    tools_dir: Path,
    env: dict[str, str],
    log_path: Path,
    mode: str = '1280x900',
    scale: float = 1.0,
) -> tuple[subprocess.Popen, subprocess.Popen, str]:
    """Start headless labwc, configure HEADLESS-1 and hold a virtual keyboard."""
    labwc_dir.mkdir(parents=True, exist_ok=True)
    (labwc_dir / 'rc.xml').write_text(RC_XML, encoding='utf-8')
    with log_path.open('w') as log_handle:
        compositor = subprocess.Popen(
            [str(tools_dir / 'labwc'), '-C', str(labwc_dir)],
            env=env, stdout=log_handle, stderr=log_handle,
        )
        try:
            def ready():
                if compositor.poll() is not None:
                    raise RuntimeError(f'labwc exited {compositor.returncode}; see {log_path}')
                return find_wayland_display(runtime_dir)

            display = wait_until(ready, 15.0, 'headless labwc socket')
            child_env = {**env, 'WAYLAND_DISPLAY': display}
            randr_cmd = [str(tools_dir / 'wlr-randr'), '--output', 'HEADLESS-1', '--custom-mode', mode]
            if scale != 1.0:
                randr_cmd += ['--scale', f'{scale:g}']
            subprocess.run(randr_cmd, env=child_env, check=True, timeout=15, capture_output=True)
            keyboard = subprocess.Popen(
                [str(tools_dir / 'wtype'), '-s', '86400000', '-k', 'Shift_L'],
                env=child_env, stdout=log_handle, stderr=log_handle,
            )
        except BaseException:
            _stop_proc(compositor)
            raise
    return compositor, keyboard, display


def wayland_env_for(runtime_dir: Path, tools_dir: Path) -> dict[str, str]:
    display = find_wayland_display(runtime_dir)
    if not display:
        raise RuntimeError(f'no Wayland socket under {runtime_dir}')
    return {
        'PATH': f'{tools_dir}:{os.environ.get("PATH", "/usr/bin:/bin")}',
        'XDG_RUNTIME_DIR': str(runtime_dir),
        'WAYLAND_DISPLAY': display,
    }


def current_output_mode(tools_dir: Path, runtime_dir: Path) -> tuple[int, int, float] | None:
    """Return HEADLESS-1's current (physical_width, physical_height, scale) from wlr-randr."""
    out = subprocess.check_output(
        [str(tools_dir / 'wlr-randr'), '--json'],
        env=wayland_env_for(runtime_dir, tools_dir), timeout=15, text=True,
    )
    for output in json.loads(out):
        if output.get('name') == 'HEADLESS-1':
            scale = float(output.get('scale') or 1.0)
            for mode in output.get('modes') or ():
                if mode.get('current'):
                    return int(mode['width']), int(mode['height']), scale
    return None


def resize_output(tools_dir: Path, runtime_dir: Path, size: tuple[int, int], scale: float) -> bool:
    """Apply SIZE and SCALE to HEADLESS-1; return False when already configured."""
    width, height = size
    target_w, target_h = round(width * scale), round(height * scale)
    current = current_output_mode(tools_dir, runtime_dir)
    if (current is not None and (current[0], current[1]) == (target_w, target_h)
            and round(current[2] * 256) == round(scale * 256)):
        return False
    mode = f'{target_w}x{target_h}'
    subprocess.run(
        [str(tools_dir / 'wlr-randr'), '--output', 'HEADLESS-1', '--custom-mode', mode, '--scale', f'{scale:g}'],
        env=wayland_env_for(runtime_dir, tools_dir), check=True, timeout=15, capture_output=True,
    )
    return True


def send_wtype(tools_dir: Path, runtime_dir: Path, groups: list[list[str]]) -> None:
    env = wayland_env_for(runtime_dir, tools_dir)
    for group in groups:
        subprocess.run([str(tools_dir / 'wtype'), *group], env=env, check=True, timeout=30)


def capture_screenshot(tools_dir: Path, runtime_dir: Path, out_path: Path) -> Path:
    out_path.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        [str(tools_dir / 'grim'), str(out_path)],
        env=wayland_env_for(runtime_dir, tools_dir), check=True, timeout=30, capture_output=True,
    )
    return out_path


def stack_contact_sheet(tools_dir: Path, images: list[Path], out_path: Path, horizontal: bool = False) -> Path:
    magick = tools_dir / 'magick'
    exe = str(magick) if magick.is_file() else (shutil.which('magick') or '')
    if not exe:
        raise FileNotFoundError('ImageMagick `magick` not found for --sheet')
    out_path.parent.mkdir(parents=True, exist_ok=True)
    flag = '+append' if horizontal else '-append'
    subprocess.run([exe, *(str(p) for p in images), flag, str(out_path)], check=True, timeout=120, capture_output=True)
    return out_path
