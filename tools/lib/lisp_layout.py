"""The Lisp tree's layout for the Python tools, from lisp/bundled.json, which Rust and
romacs-bundled-autoloads.el read too. crates/romacs-vm-gui/src/startup.rs runtime_load_path
follows the same rules.

`directories' are the library directories under lisp/, in load-path order: lisp/ comes first,
then they, then each bundled package under `packages'. Each holds inherited and native libraries
alike. `off_path' (the VM's Lisp halves) is on no load-path; international/quail is reached only
as quail/NAME. The bundled-autoloads scan, after loadup, holds the `romacs-*' libraries on the
load-path, the `runtime' ones (native libraries without the prefix), `files' and the packages';
the loaddefs files hold every other library's autoloads. Romacs's own Lisp, for lint and the
function and file checks, is the `romacs-*', `runtime' and `owned' libraries and the VM's halves,
never a package's file nor one `files' names.

A manifest without `runtime' is the older layout an old trunk or fixture keeps: there
`directories' held only Romacs's own libraries, each of them own and scanned, and GNU's sat in
the other directories of lisp/.
"""
import json
from collections import namedtuple
from pathlib import Path, PurePosixPath

LAYOUT = 'lisp/bundled.json'


def layout(root: Path) -> dict:
    return json.loads((Path(root) / LAYOUT).read_text())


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
    """The subsystem owning RELATIVE (a path from ROOT): its first directory under lisp/
    (`lisp' for a file at lisp/ itself)."""
    parts = PurePosixPath(relative).parent.parts
    if len(parts) >= 2 and parts[0] == 'lisp':
        return parts[1]
    return parts[0] if parts else ''


# A manifest read once: the sets each rule below asks about.
View = namedtuple('View', 'dirs off packages files runtime owned legacy own_tops')


def view(data: dict) -> View:
    dirs = frozenset(dir_paths(data['directories']))
    off = dir_paths(data['off_path'])
    packages = PurePosixPath(data['packages'])
    legacy = 'runtime' not in data
    own_tops = frozenset(top_directory(d) for d in (*data['directories'], *data['off_path'], data['packages']))
    return View(dirs, off, packages, frozenset(data.get('files', ())), frozenset(data.get('runtime', ())),
                frozenset(data.get('owned', ())), legacy, own_tops if legacy else frozenset())


def _on_path(parent: PurePosixPath, v: View) -> bool:
    """Whether the directory PARENT (relative to lisp/) is lisp/ or a library directory."""
    if parent == PurePosixPath('.') or parent in v.dirs:
        return True
    return v.legacy and len(parent.parts) == 1 and parent.parts[0] not in v.own_tops


def _in_package(parent: PurePosixPath, v: View) -> bool:
    return parent.parent == v.packages and parent != v.packages


def _is_own(rel: PurePosixPath, v: View) -> bool:
    name = f'lisp/{rel.as_posix()}'
    if rel.parent.is_relative_to(v.packages) or name in v.files:
        return False
    return (rel.name.startswith('romacs-') or name in v.runtime or name in v.owned
            or in_directory(rel.parent, v.off) or (v.legacy and rel.parent in v.dirs))


def _is_scanned(rel: PurePosixPath, v: View) -> bool:
    name = f'lisp/{rel.as_posix()}'
    if _in_package(rel.parent, v) or name in v.files or name in v.runtime:
        return True
    if v.legacy and rel.parent in v.dirs:
        return True
    return _on_path(rel.parent, v) and rel.name.startswith('romacs-')


def is_own_lisp(data: dict, path: Path | PurePosixPath | str) -> bool:
    """Whether PATH (from ROOT) is Romacs's own Lisp by DATA (lisp/bundled.json)."""
    p = PurePosixPath(path)
    rel = _lisp_relative(p, PurePosixPath('lisp'))
    if rel is None or p.suffix != '.el' or not rel.parts:
        return False
    return _is_own(rel, view(data))


def load_path(root: Path) -> list[Path]:
    """ROOT's runtime load-path, absolute: lisp/, its library directories in order, then
    each bundled package."""
    data = layout(root)
    lisp = Path(root).absolute() / 'lisp'
    path = [lisp, *(lisp / name for name in data['directories'] if (lisp / name).is_dir())]
    packages = lisp / data['packages']
    if packages.is_dir():
        path += sorted(p for p in packages.iterdir() if p.is_dir())
    return path


def library(root: Path, name: str) -> Path:
    """The file of library NAME on ROOT's load-path, as `load' finds NAME: a bare name without
    `.el', or one under a directory the path reaches only through it (quail/NAME). LookupError
    when no directory holds it or more than one does."""
    if not name or name.endswith('.el') or PurePosixPath(name).is_absolute() or '..' in PurePosixPath(name).parts:
        raise ValueError(f'library {name!r}: give a library name, without .el')
    found = [d / f'{name}.el' for d in load_path(root) if (d / f'{name}.el').is_file()]
    if not found:
        raise LookupError(f'library {name}: on no directory of the load-path of {Path(root) / "lisp"}')
    if len(found) > 1:
        raise LookupError(f'library {name}: ambiguous, {", ".join(map(str, found))}')
    return found[0]


def library_name(path: Path | PurePosixPath | str) -> str:
    """The name `load' takes for PATH (from ROOT): its file name without `.el', under quail/
    for a quail table."""
    p = PurePosixPath(path)
    return f'{p.parent.name}/{p.stem}' if p.parent.name == 'quail' else p.stem


def current_path(root: Path, recorded: str) -> str:
    """RECORDED, a path from ROOT of a library a record names, where ROOT has that library now:
    RECORDED when it still exists, else the one file its library name finds on the load-path;
    RECORDED itself when that finds none or several, so a record of a gone file stays gone."""
    if (Path(root) / recorded).is_file() or not recorded.startswith('lisp/') or not recorded.endswith('.el'):
        return recorded
    try:
        return library(root, library_name(recorded)).relative_to(Path(root).absolute()).as_posix()
    except (LookupError, ValueError):
        return recorded


def _lisp_files(root: Path, want_scanned: bool) -> list[Path]:
    lisp = Path(root) / 'lisp'
    v = view(layout(root))
    out = []
    for p in lisp.rglob('*.el'):
        rel = _lisp_relative(p, lisp)
        if rel is not None and not in_directory(rel.parent, v.off) and _is_scanned(rel, v) == want_scanned:
            out.append(p)
    return sorted(out)


def census_files(root: Path) -> list[Path]:
    """The files the census loads: every .el under lisp/ (ignored build output too) that the
    bundled-autoloads scan does not hold and that is outside the VM's halves: the libraries the
    census has always measured, and the generated files (generated_files) as support. Romacs's
    runtime files are load scripts or have suites of their own."""
    return _lisp_files(root, want_scanned=False)


def generated_files(root: Path) -> set[str]:
    """The generated files lisp/ keeps, relative to ROOT: lisp/GENERATED's and the loaddefs files."""
    listed = {line.strip() for line in (Path(root) / 'lisp/GENERATED').read_text().splitlines()
              if line.strip() and not line.startswith('#')}
    return listed | {str(p.relative_to(root)) for p in (Path(root) / 'lisp').rglob('*loaddefs.el')}


def loaddefs_directories(root: Path) -> list[Path]:
    """The directories tools/lisp-loaddefs generates the loaddefs files from: every directory of
    lisp/ (GNU's build rule, lisp/Makefile.in SUBDIRS_ALMOST), less the bundled packages and the
    VM's halves."""
    lisp = Path(root) / 'lisp'
    data = layout(root)
    out = dir_paths((*data['off_path'], data['packages']))
    return sorted(d for d in [lisp, *lisp.rglob('*')] if d.is_dir()
                  and (d == lisp or not in_directory(PurePosixPath(d).relative_to(lisp), out)))


def is_scanned(root: Path, path: Path) -> bool:
    """Whether the bundled-autoloads scan, not the loaddefs files, holds PATH's autoloads."""
    rel = _lisp_relative(path, Path(root) / 'lisp')
    if rel is None:
        return False
    return _is_scanned(rel, view(layout(root)))


def scanned_files(root: Path) -> list[Path]:
    """The .el files is_scanned holds, outside the VM's halves."""
    return _lisp_files(root, want_scanned=True)
