"""The Lisp tree's layout for the Python tools, from lisp/bundled.json, which Rust and
romacs-bundled-autoloads.el read too: Romacs's subsystem directories, the packages' directory,
the directories on no load-path, and `files' the bundled-autoloads scan holds besides.
crates/romacs-vm-gui/src/startup.rs runtime_load_path follows the same rules.
"""
import json
from pathlib import Path, PurePosixPath


def layout(root: Path) -> dict:
    return json.loads((root / 'lisp/bundled.json').read_text())


def top_directory(name: str) -> str:
    """The top-level directory component of NAME, a path relative to lisp/."""
    return PurePosixPath(name).parts[0]


def dir_paths(dirs) -> tuple[PurePosixPath, ...]:
    """Normalized relative directory paths for DIRS."""
    return tuple(PurePosixPath(d) for d in dirs)


def in_directory(rel: PurePosixPath, dirs) -> bool:
    """Whether REL (a path relative to lisp/) lies in or under any directory in DIRS."""
    return any(rel.is_relative_to(d) for d in dirs)


def _lisp_relative(path: Path | PurePosixPath | str, lisp: Path | PurePosixPath) -> PurePosixPath | None:
    """PATH relative to LISP as a PurePosixPath, or None when outside LISP."""
    try:
        return PurePosixPath(path).relative_to(lisp)
    except ValueError:
        return None


def subsystem(relative: Path | PurePosixPath | str) -> str:
    """The subsystem owning RELATIVE (a path from ROOT): the domain under
    lisp/romacs/, else the directory under lisp/ (`lisp' for a file at root)."""
    parts = PurePosixPath(relative).parent.parts
    if len(parts) >= 3 and parts[:2] == ('lisp', 'romacs'):
        return parts[2]
    if len(parts) >= 2:
        return parts[1]
    return parts[0] if parts else ''


def _own_tops(data: dict) -> set[str]:
    return {top_directory(name) for name in (*data['directories'], *data['off_path'], data['packages'])}


def own_directories(root: Path) -> set[str]:
    """The top-level directory names under lisp/ that are not GNU's directories."""
    return _own_tops(layout(root))


def is_gnu_directory(root: Path, directory: Path) -> bool:
    return directory.parent == root / 'lisp' and directory.name not in own_directories(root)


def is_own_lisp(data: dict, path: Path | PurePosixPath | str) -> bool:
    """Whether PATH (from ROOT) is Romacs's own Lisp by DATA (lisp/bundled.json)."""
    p = PurePosixPath(path)
    rel = _lisp_relative(p, PurePosixPath('lisp'))
    if rel is None or p.suffix != '.el' or not rel.parts:
        return False
    parent = rel.parent
    if parent.is_relative_to(PurePosixPath(data['packages'])) or str(p) in data.get('files', ()):
        return False
    return (parent in frozenset(dir_paths(data['directories']))
            or in_directory(parent, dir_paths(data['off_path']))
            or p.name.startswith('romacs-')
            or str(p) in data.get('owned', ()))


def romacs_load_path(root: Path) -> list[Path]:
    """Romacs's subsystem directories in their load-path order, then each package."""
    data = layout(root)
    lisp = root / 'lisp'
    path = [lisp / name for name in data['directories'] if (lisp / name).is_dir()]
    packages = lisp / data['packages']
    if packages.is_dir():
        path += sorted(p for p in packages.iterdir() if p.is_dir())
    return path


def _is_scanned(rel: PurePosixPath, data: dict, dirs: frozenset[PurePosixPath], own_tops: set[str]) -> bool:
    parent = rel.parent
    packages = PurePosixPath(data['packages'])
    on_gnu_path = parent == PurePosixPath('.') or (len(parent.parts) == 1 and parent.parts[0] not in own_tops)
    return (parent in dirs
            or (parent.parent == packages and parent != packages)
            or (on_gnu_path and rel.name.startswith('romacs-'))
            or f'lisp/{rel.as_posix()}' in data.get('files', ()))


def _lisp_files(root: Path, want_scanned: bool) -> list[Path]:
    lisp = root / 'lisp'
    data = layout(root)
    off = dir_paths(data['off_path'])
    dirs = frozenset(dir_paths(data['directories']))
    own_tops = _own_tops(data)
    out = []
    for p in lisp.rglob('*.el'):
        rel = _lisp_relative(p, lisp)
        if rel is not None and not in_directory(rel.parent, off) and _is_scanned(rel, data, dirs, own_tops) == want_scanned:
            out.append(p)
    return sorted(out)


def census_files(root: Path) -> list[Path]:
    """The files the census loads: every .el under lisp/ (ignored build output too) that the
    bundled-autoloads scan does not hold and that is outside the VM's halves. Romacs's runtime files
    are load scripts or have suites of their own; the rest are the libraries the census has always
    measured, GNU's among them, and the generated files (generated_files) as support."""
    return _lisp_files(root, want_scanned=False)


def generated_files(root: Path) -> set[str]:
    """The generated files lisp/ keeps, relative to ROOT: lisp/GENERATED's and the loaddefs files."""
    listed = {line.strip() for line in (root / 'lisp/GENERATED').read_text().splitlines()
              if line.strip() and not line.startswith('#')}
    return listed | {str(p.relative_to(root)) for p in (root / 'lisp').rglob('*loaddefs.el')}


def loaddefs_directories(root: Path) -> list[Path]:
    """The directories tools/lisp-loaddefs generates the loaddefs files from: GNU's build rule
    (every directory of lisp/ but obsolete/ and term/, lisp/Makefile.in SUBDIRS_ALMOST), which takes
    Romacs's subsystem directories in too, less the bundled packages and the VM's halves."""
    lisp = root / 'lisp'
    data = layout(root)
    out = dir_paths((*data['off_path'], data['packages'], 'obsolete', 'term'))
    return sorted(d for d in [lisp, *lisp.rglob('*')] if d.is_dir()
                  and (d == lisp or not in_directory(PurePosixPath(d).relative_to(lisp), out)))


def is_scanned(root: Path, path: Path) -> bool:
    """Whether the bundled-autoloads scan, not the loaddefs files, holds PATH's autoloads: Romacs's
    runtime files (its subsystem directories and `romacs-*' files on GNU's load-path) and the
    packages, whose cookies run after loadup; lisp/bundled.json `files' names any other."""
    rel = _lisp_relative(path, root / 'lisp')
    if rel is None:
        return False
    data = layout(root)
    return _is_scanned(rel, data, frozenset(dir_paths(data['directories'])), _own_tops(data))


def scanned_files(root: Path) -> list[Path]:
    """The .el files is_scanned holds, outside the VM's halves."""
    return _lisp_files(root, want_scanned=True)
