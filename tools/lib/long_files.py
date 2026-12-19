#!/usr/bin/env python3
"""Long-file census for non-test Rust and Romacs's own Lisp.

Scope: every tracked (or trackable) non-test .rs file under crates/ outside
crates/vendor/ (as tools/lib/rust_functions.py scopes them, counting only lines
outside `#[cfg(test)]` and `#[test]` items), plus Romacs's own .el files
(as tools/lib/lisp_functions.py scopes them from lisp/bundled.json).

A deliberately long file is declared in a comment of the file:
`SMELL(long-file): reason`.

tools/lib/smells.py holds every undeclared file over LONG_FILE_LINES to its
merge-base: no new file may cross the limit, and no file already over it may
grow.
"""
import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import lisp_functions  # noqa: E402
import lisp_layout  # noqa: E402
import rust_functions  # noqa: E402
import unsafe_census  # noqa: E402

LONG_FILE_LINES = 800
KIND = 'long_files'
MARK = re.compile(r'\bSMELL\(long-file\):[ \t]*\S')
DECLARE = 'declare it with `SMELL(long-file): reason` in a comment of the file'


def lisp_comments(src):
    """The `;` comment text of Elisp SRC, string and character literals skipped."""
    out, i, n = [], 0, len(src)
    while i < n:
        c = src[i]
        if c == ';':
            end = src.find('\n', i)
            end = n if end < 0 else end
            out.append(src[i:end])
            i = end
        elif c == '"':
            try:
                i = lisp_functions.skip_string(src, i)
            except lisp_functions.ReadError:
                break
        elif c == '?':
            i = lisp_functions.skip_char(src, i)
        else:
            i += 1
    return '\n'.join(out)


def non_test_lines(src, code):
    """Lines of Rust SRC outside `#[cfg(test)]` and `#[test]` items."""
    total = len(src.splitlines())
    spans = rust_functions.test_spans(code)
    if not spans:
        return total
    line_of = lisp_functions.line_index(src)
    test_only = set()
    for start, end in spans:
        if end <= start:
            continue
        first, last = line_of(start), line_of(end - 1)
        line_start = src.rfind('\n', 0, start) + 1
        if src[line_start:start].strip():
            first += 1
        line_end = src.find('\n', end)
        line_end = len(src) if line_end < 0 else line_end
        if src[end:line_end].strip():
            last -= 1
        test_only.update(range(first, last + 1))
    return total - len(test_only)


def rust_long(src, lexed=None, limit=LONG_FILE_LINES):
    """Non-test line count of Rust SRC when over LIMIT and undeclared, else None."""
    code, comments, _ = lexed or unsafe_census.lex(src)
    lines = non_test_lines(src, code)
    if lines <= limit:
        return None
    notes = '\n'.join(text for _, _, text in comments)
    return None if MARK.search(notes) else lines


def lisp_long(src, limit=LONG_FILE_LINES):
    """Line count of Elisp SRC when over LIMIT and undeclared, else None."""
    lines = len(src.splitlines())
    if lines <= limit:
        return None
    return None if MARK.search(lisp_comments(src)) else lines


def census(rust_sources, lisp_sources, limit=LONG_FILE_LINES):
    """{path: lines} of undeclared over-LIMIT files among RUST_SOURCES and LISP_SOURCES."""
    found = {}
    rust = [(path, text, unsafe_census.lex(text)) for path, text in sorted(rust_sources)
            if rust_functions.own(path)]
    tests = set().union(*(rust_functions.test_modules(path, text, lex[0]) for path, text, lex in rust))
    for path, text, lex in rust:
        if path in tests:
            continue
        lines = rust_long(text, lex, limit)
        if lines is not None:
            found[path] = lines
    for path, text in sorted(lisp_sources):
        lines = lisp_long(text, limit)
        if lines is not None:
            found[path] = lines
    return found


def working_lisp_sources(root):
    """(path, text) of Romacs's own Lisp in the working tree at ROOT."""
    layout_path = Path(root) / lisp_functions.LAYOUT
    if not layout_path.is_file():
        return []
    layout = json.loads(layout_path.read_text())
    return lisp_functions.working_sources(root, layout)


def tree_census(root, limit=LONG_FILE_LINES):
    """census of the working tree at ROOT."""
    return census(rust_functions.working_sources(root), working_lisp_sources(root), limit)


def commit_census(root, commit, limit=LONG_FILE_LINES):
    """census of COMMIT's tree, read from git's objects."""
    _, lisp = lisp_functions.commit_sources(root, commit)
    return census(rust_functions.commit_sources(root, commit), lisp, limit)


def moves(base, tree):
    """{TREE path: BASE path} of the Lisp files a change moved: each TREE path BASE lacks,
    with the one BASE path TREE lacks of the same library name (unique on the load-path)."""
    gone = {}
    for path in base:
        if path.endswith('.el') and path not in tree:
            gone.setdefault(lisp_layout.library_name(path), []).append(path)
    return {path: gone[name][0] for path in tree if path.endswith('.el') and path not in base
            for name in [lisp_layout.library_name(path)] if len(gone.get(name, ())) == 1}


def rises(base, tree, limit=LONG_FILE_LINES):
    """Why TREE adds or grows an undeclared long file over BASE, one line each; a moved
    Lisp file is held to its lines at its old path."""
    found = []
    moved = moves(base, tree)
    for path, lines in sorted(tree.items()):
        was = base.get(moved.get(path, path))
        if was is None:
            found.append(f'{KIND}: {path} is {lines} lines, over {limit}; '
                         f'fix: split it into smaller cohesive modules, or {DECLARE}')
        elif lines > was:
            found.append(f'{KIND}: {path} grew to {lines} lines from {was}; '
                         f'fix: split out a cohesive module instead of growing it, or {DECLARE}')
    return found
