#!/usr/bin/env python3
"""Focused ERT dependency indexing for Emacs Lisp sources and test suites.

Scans Elisp files structurally (ignoring comments, strings, character literals
and quoted/literal containers) to extract:
  - suite membership (unquoted `ert-deftest`)
  - provided features (`provide` plus file stem)
  - required/loaded features (`require`, `load`, `load-file`, `load-library`
    including common literal wrappers like `expand-file-name`, `locate-library`,
    `file-name-concat` and literal-suffix `concat`)
  - top-level/unquoted definitions (excluding single-arg `defvar` forward
    declarations and `nil`/`t`)
  - code symbol references (excluding comments, strings, character literals,
    numbers and keywords)

Per-root file summaries are cached outside the checkout keyed by code version,
canonical root path and file stat metadata, skipping racy recently-modified
entries so same-tick overwrites cannot produce stale hits.
"""
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import re
import time

SCHEMA_VERSION = 1
RACY_NS = 1_000_000_000

STANDARD_DEFINERS = frozenset((
    'defun', 'defmacro', 'defsubst', 'defconst', 'defcustom', 'defface', 'defgroup',
    'cl-defun', 'cl-defmacro', 'cl-defsubst', 'cl-defgeneric', 'cl-iter-defun',
    'iter-defun', 'define-inline', 'define-minor-mode', 'define-derived-mode',
    'define-globalized-minor-mode', 'define-generic-mode', 'defsetf',
    'define-setf-expander', 'evil-define-command', 'evil-define-motion',
    'evil-define-operator', 'evil-define-text-object', 'evil-define-state',
    'evil-define-type',
))
FORWARD_VAR_DEFINERS = frozenset(('defvar', 'defvar-local'))
QUOTED_NAME_DEFINERS = frozenset(('defalias', 'defvaralias', 'define-error'))
LOAD_FORMS = frozenset(('load', 'load-file', 'load-library'))
IGNORED_DEF_NAMES = frozenset(('nil', 't'))

_CHAR_LIT = (
    r'\?(?:\\(?:[CMSHsA]-|\^))*'
    r'(?:\\(?:N\{[^}]*\}|u[0-9a-fA-F]{4}|U[0-9a-fA-F]{8}|x[0-9a-fA-F]+|[0-7]{1,3}|.)|.)'
)
_STRING_LIT = r'"(?:[^"\\]|\\.)*"'
_COMMENT = r';[^\n]*'
_DELIM = r"[\s()\[\]'\"`,;]"

STRIP_NON_CODE = re.compile(rf'{_STRING_LIT}|{_COMMENT}|{_CHAR_LIT}')
CODE_SYMBOL = re.compile(r"(?:\\.|[^\s()\[\]'\"`,;#])+")

SCAN_FORMS = re.compile(
    rf'{_STRING_LIT}|{_COMMENT}|{_CHAR_LIT}|\\.'
    r"|#'"
    rf"|(?P<quote>(?:['`]\s*)+(?:(?:#s|#)?\(|#?\[)|\(\s*quote(?={_DELIM})|#s\(|#\(|#\[|\[)"
    rf"|(?P<form>\(\s*(?P<head>(?:ert-deftest|provide|require|load(?:-(?:file|library))?"
    rf"|(?:cl-|evil-|iter-)?def[a-z-]+))(?={_DELIM}))"
)
SKIP_BALANCED = re.compile(
    rf'{_STRING_LIT}|{_COMMENT}|{_CHAR_LIT}|\\.|(?P<open>\(|\[)|(?P<close>\)|\])'
)
FORM_TOKEN = re.compile(
    rf'[ \t\r\n\f]+|{_COMMENT}|(?P<str>{_STRING_LIT})|{_CHAR_LIT}'
    r'|(?P<open>#s\(|#\(|#\[|\(|\[)'
    r'|(?P<close>\)|\])'
    r"|(?P<pre>,@|#'|['`,])"
    r"|(?P<sym>(?:\\.|[^\s()\[\]'\"`,;#])+)"
)

_CODE_HASH = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()[:16]


@dataclass(frozen=True)
class FileInfo:
    is_suite: bool
    provides: frozenset[str]
    requires: frozenset[str]
    definitions: frozenset[str]
    symbols: frozenset[str]


def _skip_balanced(text: str, pos: int) -> int:
    depth = 1
    for match in SKIP_BALANCED.finditer(text, pos):
        group = match.lastgroup
        if group == 'open':
            depth += 1
        elif group == 'close':
            depth -= 1
            if depth == 0:
                return match.end()
    return len(text)


def _parse_form(text: str, open_pos: int) -> tuple[list, int]:
    """Parse one balanced list starting at '(' at OPEN_POS."""
    stack: list[list] = [[]]
    prefix = ''
    for match in FORM_TOKEN.finditer(text, open_pos + 1):
        group = match.lastgroup
        if not group:
            continue
        token = match.group(group)
        if group == 'pre':
            prefix += token
            continue
        if group == 'open':
            stack.append([prefix, token])
            prefix = ''
        elif group == 'close':
            if len(stack) == 1:
                return stack[0], match.end()
            closed = stack.pop()
            stack[-1].append(('list', closed[0], closed[1], closed[2:]))
        elif group == 'str':
            stack[-1].append(('str', prefix, token[1:-1]))
            prefix = ''
        else:
            stack[-1].append(('sym', prefix, token))
            prefix = ''
    return stack[0], len(text)


def _quoted_symbol(item) -> str | None:
    if item[0] == 'sym' and item[1] == "'":
        return item[2]
    if item[0] == 'list' and not item[1] and item[2] == '(' and len(item[3]) == 2:
        head, arg = item[3]
        if head[0] == 'sym' and not head[1] and head[2] == 'quote' and arg[0] == 'sym' and not arg[1]:
            return arg[2]
    return None


def _stem_from_literal(raw: str) -> str | None:
    text = raw.replace('\\"', '"').replace('\\\\', '\\')
    name = text.rsplit('/', 1)[-1]
    for suffix in ('.el.gz', '.elc', '.el'):
        if name.endswith(suffix):
            name = name[:-len(suffix)]
            break
    return name or None


def _literal_load_target(item) -> str | None:
    if item[0] == 'str' and not item[1]:
        return _stem_from_literal(item[2])
    if item[0] == 'list' and not item[1] and item[2] == '(' and item[3]:
        head = item[3][0]
        if head[0] != 'sym' or head[1]:
            return None
        fn, args = head[2], item[3][1:]
        if fn in ('expand-file-name', 'locate-library') and args:
            return _literal_load_target(args[0])
        if fn == 'file-name-concat' and args:
            return _literal_load_target(args[-1])
        if fn == 'concat' and args and args[-1][0] == 'str' and not args[-1][1]:
            if args[-1][2].endswith(('.el', '.elc', '.el.gz')):
                return _stem_from_literal(args[-1][2])
    return None


def _peek_next_symbol(text: str, pos: int) -> str | None:
    cur = pos
    while (match := FORM_TOKEN.match(text, cur)) and not match.lastgroup:
        cur = match.end()
    if match and match.lastgroup == 'sym':
        return match.group('sym')
    return None


def _record_definition(head: str, text: str, start: int, after_head: int, defs: set[str]) -> None:
    name = None
    if head in FORWARD_VAR_DEFINERS:
        items, _ = _parse_form(text, start)
        if len(items) >= 3 and items[1][0] == 'sym' and not items[1][1]:
            name = items[1][2]
    elif head in QUOTED_NAME_DEFINERS:
        items, _ = _parse_form(text, start)
        if len(items) >= 2:
            name = _quoted_symbol(items[1])
    elif head == 'cl-defstruct':
        items, _ = _parse_form(text, start)
        if len(items) >= 2:
            if items[1][0] == 'sym' and not items[1][1]:
                name = items[1][2]
            elif items[1][0] == 'list' and items[1][2] == '(' and items[1][3]:
                first = items[1][3][0]
                if first[0] == 'sym' and not first[1]:
                    name = first[2]
    elif head in STANDARD_DEFINERS:
        name = _peek_next_symbol(text, after_head)
    if name and name not in IGNORED_DEF_NAMES:
        defs.add(name)


def scan_source(text: str, *, include_symbols: bool = True) -> FileInfo:
    """Extract suite flag, provides, requires/loads, definitions and code symbols."""
    is_suite = False
    provides: set[str] = set()
    requires: set[str] = set()
    defs: set[str] = set()
    pos, length = 0, len(text)
    while pos < length:
        match = SCAN_FORMS.search(text, pos)
        if not match:
            break
        group = match.lastgroup
        if not group:
            pos = match.end()
            continue
        if group == 'quote':
            pos = _skip_balanced(text, match.end())
            continue
        head = match.group('head')
        pos = match.end()
        if head == 'ert-deftest':
            is_suite = True
        elif head == 'provide':
            items, pos = _parse_form(text, match.start())
            if len(items) >= 2 and (sym := _quoted_symbol(items[1])):
                provides.add(sym)
        elif head == 'require':
            items, pos = _parse_form(text, match.start())
            if len(items) >= 2 and (sym := _quoted_symbol(items[1])):
                requires.add(sym)
            if len(items) >= 3 and (target := _literal_load_target(items[2])):
                requires.add(target)
        elif head in LOAD_FORMS:
            items, pos = _parse_form(text, match.start())
            if len(items) >= 2 and (target := _literal_load_target(items[1])):
                requires.add(target)
        else:
            _record_definition(head, text, match.start(), pos, defs)
    if include_symbols:
        clean = STRIP_NON_CODE.sub(' ', text)
        symbols = frozenset(s for s in CODE_SYMBOL.findall(clean) if not s.startswith(':') and not s[0].isdigit())
    else:
        symbols = frozenset()
    return FileInfo(is_suite, frozenset(provides), frozenset(requires), frozenset(defs), symbols)


def scan_file(path: Path, *, include_symbols: bool = True) -> FileInfo:
    return scan_source(path.read_text(encoding='utf-8', errors='replace'), include_symbols=include_symbols)


def _cache_dir() -> Path | None:
    custom = os.environ.get('ROMACS_ERT_INDEX_CACHE')
    if custom is not None:
        if custom.lower() in ('', '0', 'off', 'false', 'none'):
            return None
        return Path(custom)
    base = os.environ.get('XDG_CACHE_HOME') or Path.home() / '.cache'
    return Path(base) / 'romacs' / 'ert-index'


def _cache_path(root: Path, include_symbols: bool) -> Path | None:
    directory = _cache_dir()
    if directory is None:
        return None
    root_hash = hashlib.sha256(str(root.resolve()).encode('utf-8')).hexdigest()[:16]
    mode = 's' if include_symbols else 'n'
    return directory / f'v{SCHEMA_VERSION}-{_CODE_HASH}-{root_hash}-{mode}.json'


def _stat_key(st: os.stat_result) -> list[int]:
    return [st.st_mtime_ns, st.st_ctime_ns, st.st_size, st.st_ino, st.st_dev]


def _encode_entry(stat_key: list[int], info: FileInfo) -> dict:
    return {
        'stat': stat_key,
        'suite': info.is_suite,
        'provides': sorted(info.provides),
        'requires': sorted(info.requires),
        'defs': sorted(info.definitions),
        'syms': sorted(info.symbols),
    }


def _decode_entry(raw: dict) -> FileInfo | None:
    try:
        return FileInfo(
            bool(raw['suite']),
            frozenset(raw['provides']),
            frozenset(raw['requires']),
            frozenset(raw['defs']),
            frozenset(raw['syms']),
        )
    except (KeyError, TypeError):
        return None


def _load_cache(path: Path | None, root_resolved: str) -> dict[str, dict]:
    if path is None:
        return {}
    try:
        payload = json.loads(path.read_text(encoding='utf-8'))
    except (OSError, ValueError):
        return {}
    if not isinstance(payload, dict) or payload.get('version') != SCHEMA_VERSION or payload.get('root') != root_resolved:
        return {}
    files = payload.get('files')
    return files if isinstance(files, dict) else {}


def _save_cache(path: Path | None, root_resolved: str, files: dict[str, dict]) -> None:
    if path is None:
        return
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        scratch = path.with_suffix(f'.{os.getpid()}.tmp')
        scratch.write_text(json.dumps({'version': SCHEMA_VERSION, 'root': root_resolved, 'files': files}),
                           encoding='utf-8')
        os.replace(scratch, path)
    except OSError:
        pass


def index_root(root: Path, *, include_symbols: bool = True) -> dict[Path, FileInfo]:
    """Index all .el files under ROOT, reusing cached non-racy stat-matching entries."""
    root = Path(root)
    if not root.is_dir():
        return {}
    root_resolved = str(root.resolve())
    cache_file = _cache_path(root, include_symbols)
    cached = _load_cache(cache_file, root_resolved)
    now_ns = time.time_ns()

    result: dict[Path, FileInfo] = {}
    updated: dict[str, dict] = {}
    dirty = False
    seen_rel: set[str] = set()

    for dirpath, _, filenames in os.walk(root):
        base = Path(dirpath)
        for name in filenames:
            if not name.endswith('.el'):
                continue
            path = base / name
            try:
                st = path.stat()
            except OSError:
                continue
            rel = path.relative_to(root).as_posix()
            seen_rel.add(rel)
            key = _stat_key(st)
            racy = now_ns - st.st_mtime_ns < RACY_NS
            entry = None if racy else cached.get(rel)
            if isinstance(entry, dict) and entry.get('stat') == key:
                info = _decode_entry(entry)
                if info is not None:
                    result[path] = info
                    updated[rel] = entry
                    continue
            try:
                info = scan_file(path, include_symbols=include_symbols)
            except OSError:
                continue
            result[path] = info
            if not racy:
                updated[rel] = _encode_entry(key, info)
                dirty = True
            elif rel in cached:
                dirty = True

    if dirty or len(updated) != len(cached) or any(k not in seen_rel for k in cached):
        _save_cache(cache_file, root_resolved, updated)
    return result


def ert_suites(paths, lisp, tests, suites=None, *, transitive=False, patterns=None) -> dict[Path, set[Path]]:
    """Map each path in PATHS to its related ERT suites.

    Discovers suites under TESTS when SUITES is None. Follows:
    - conventional suite name patterns (PATTERNS(stem))
    - literal require/load edges across test helpers, suites, and (when
      TRANSITIVE) libraries under LISP
    - symbol definition -> code reference edges from PATHS and reached test
      helpers into all test files (helpers and suites), so changes flow through
      helpers (e.g. evil-core -> evil-test-helpers -> evil-editing-tests) and
      exported suite helpers reach dependent suites.
    """
    ordered_paths = list(dict.fromkeys(paths))
    if not ordered_paths:
        return {}

    test_index: dict[Path, FileInfo] = {}
    for root in tests:
        test_index.update(index_root(Path(root), include_symbols=True))

    if suites is None:
        suite_set = {p for p, info in test_index.items() if info.is_suite}
    else:
        suite_set = set(suites)
        for p in suite_set:
            if p not in test_index and p.is_file():
                test_index[p] = scan_file(p, include_symbols=True)

    lisp_index = index_root(Path(lisp), include_symbols=False) if transitive else {}
    all_info: dict[Path, FileInfo] = {**lisp_index, **test_index}
    for p in ordered_paths:
        if p not in all_info and p.is_file():
            all_info[p] = scan_file(p, include_symbols=False)

    feature_readers: dict[str, set[Path]] = {}
    for p, info in all_info.items():
        for feature in info.requires:
            feature_readers.setdefault(feature, set()).add(p)

    # Invert symbols only for definitions that can seed or bridge test helpers.
    helper_paths = {p for p in test_index if p not in suite_set}
    def_owners = set(ordered_paths) | helper_paths
    wanted_defs: set[str] = set()
    for owner in def_owners:
        if info := all_info.get(owner):
            wanted_defs.update(info.definitions)

    symbol_readers: dict[str, set[Path]] = {}
    if wanted_defs:
        for q, qinfo in test_index.items():
            for sym in wanted_defs & qinfo.symbols:
                symbol_readers.setdefault(sym, set()).add(q)

    result: dict[Path, set[Path]] = {}
    for path in ordered_paths:
        named = {p for pat in patterns(path.stem) for p in suite_set if p.match(pat)} if patterns else set()
        seen: set[Path] = set()
        todo = [path, *named]
        while todo:
            current = todo.pop()
            if current in seen:
                continue
            seen.add(current)
            info = all_info.get(current)
            provides = (info.provides | {current.stem}) if info else {current.stem}
            for feature in provides:
                todo.extend(feature_readers.get(feature, ()))
            if info and (current == path or current in helper_paths):
                for name in info.definitions:
                    todo.extend(symbol_readers.get(name, ()))
        result[path] = seen & suite_set
    return result
