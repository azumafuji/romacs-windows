"""Reusable ERT source facts. The impact map owns selection and dependency traversal."""
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import tempfile

import lisp_functions as el

VERSION = hashlib.sha256(Path(__file__).read_bytes() + Path(el.__file__).read_bytes()).hexdigest()
STANDARD_DEFINERS = el.DEFINERS | frozenset((
    'defconst', 'defcustom', 'defface', 'defgroup', 'cl-defstruct',
    'define-generic-mode', 'defsetf',
    'define-setf-expander', 'evil-define-command', 'evil-define-motion',
    'evil-define-operator', 'evil-define-text-object', 'evil-define-state',
    'evil-define-type',
))
FORWARD_VAR_DEFINERS = frozenset(('defvar', 'defvar-local'))
QUOTED_NAME_DEFINERS = frozenset(('defalias', 'defvaralias', 'define-error'))
LOAD_FORMS = frozenset(('load', 'load-file', 'load-library'))
IGNORED_DEF_NAMES = frozenset(('nil', 't'))

DEFINERS = STANDARD_DEFINERS | QUOTED_NAME_DEFINERS | FORWARD_VAR_DEFINERS


@dataclass(frozen=True)
class FileInfo:
    is_suite: bool
    provides: frozenset[str]
    requires: frozenset[str]
    definitions: frozenset[str]
    symbols: frozenset[str]


def _stem_from_literal(raw: str) -> str | None:
    text = raw.replace('\\"', '"').replace('\\\\', '\\')
    name = text.rsplit('/', 1)[-1]
    for suffix in ('.el.gz', '.elc', '.el'):
        if name.endswith(suffix):
            name = name[:-len(suffix)]
            break
    return name or None


def call_head(node):
    """A quoted pcase pattern such as ('cl-defstruct BODY) is not a call."""
    if node.kids and not node.kids[0].prefix:
        return el.head(node)


def quoted(node):
    if node.kind == 'atom' and node.prefix == "'":
        return node.text
    if not node.prefix and call_head(node) == 'quote' and len(node.kids) == 2:
        arg = node.kids[1]
        if arg.kind == 'atom' and not arg.prefix:
            return arg.text
    return None


def load_name(node):
    while not node.prefix and node.kind == 'list' and len(node.kids) > 1:
        if call_head(node) in ('expand-file-name', 'locate-library'):
            node = node.kids[1]
        elif call_head(node) in ('file-name-concat', 'concat'):
            node = node.kids[-1]
        else:
            return None
    if node.kind == 'string':
        return _stem_from_literal(node.text[1:-1])


def definition(head, kids):
    # Forward declarations and analyzer patterns like (defun ert-deftest)
    # name symbols without defining them. A slotless structure is valid.
    if len(kids) < 3 and head != 'cl-defstruct':
        return None
    arg = kids[1]
    if head in QUOTED_NAME_DEFINERS:
        return quoted(arg)
    if head == 'cl-defstruct' and arg.kids:
        arg = arg.kids[0]
    if arg.kind == 'atom' and not arg.prefix:
        return arg.text


def symbols_in(nodes):
    """Quoted data can reference commands too, for example in key binding tables."""
    todo = list(nodes)
    while todo:
        node = todo.pop()
        if node.kind == 'atom' and not node.text.startswith((':', '?')) and not node.text[0].isdigit():
            yield node.text
        todo.extend(node.kids)


def scan_source(text, *, include_symbols=True):
    provides, requires, defs = set(), set(), set()
    is_suite = False
    todo = el.read(text)
    symbols = frozenset(symbols_in(todo)) if include_symbols else frozenset()
    while todo:
        node = todo.pop()
        if node.text != '(' or node.prefix not in ('', "#'"):
            continue
        head = call_head(node)
        if head == 'quote':
            continue
        kids = node.kids
        todo.extend(kids)
        if len(kids) < 2:
            continue
        if head == 'ert-deftest':
            is_suite = True
        elif head in ('require', 'provide'):
            if name := quoted(kids[1]):
                (requires if head == 'require' else provides).add(name)
            if head == 'require' and len(kids) > 2 and (target := load_name(kids[2])):
                requires.add(target)
        elif head in LOAD_FORMS:
            if target := load_name(kids[1]):
                requires.add(target)
        elif head in DEFINERS:
            name = definition(head, kids)
            if name and name not in IGNORED_DEF_NAMES:
                defs.add(name)
    return FileInfo(is_suite, frozenset(provides), frozenset(requires), frozenset(defs), symbols)


def scan_file(path, *, include_symbols, data=None):
    if data is None:
        data = path.read_bytes()
    try:
        return scan_source(data.decode('utf-8', errors='replace'), include_symbols=include_symbols)
    except el.ReadError as error:
        raise ValueError(f'Cannot index {path}: {error}') from error


def _cache_path(root, include_symbols):
    directory = os.environ.get('ROMACS_ERT_INDEX_CACHE')
    if directory == 'off':
        return None
    if not directory:
        base = os.environ.get('XDG_CACHE_HOME') or Path.home() / '.cache'
        directory = Path(base) / 'romacs' / 'ert-index'
    # A bounded, replaceable snapshot per suite directory, shared across
    # worktrees. Only source bytes and reader version determine a hit.
    return Path(directory) / f'{root.name}-{"tests" if include_symbols else "libraries"}.json'


def _read_cache(path):
    if path:
        try:
            version, entries = json.loads(path.read_bytes())
            if version == VERSION and isinstance(entries, dict):
                return entries
        except (OSError, ValueError, TypeError):
            pass
    return {}


def _publish(path, entries):
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=path.parent) as temp:
            scratch = Path(temp) / 'index'
            scratch.write_text(json.dumps([VERSION, entries]), encoding='utf-8')
            scratch.replace(path)
    except OSError:
        pass  # The index is optional, including on read-only filesystems.


def _cached(entry):
    if isinstance(entry, list) and len(entry) == 5 and isinstance(entry[0], bool):
        if all(isinstance(field, list) and all(isinstance(s, str) for s in field) for field in entry[1:]):
            return FileInfo(entry[0], *map(frozenset, entry[1:]))
    return None


def index_root(root, *, include_symbols):
    cache = _cache_path(root, include_symbols)
    previous = _read_cache(cache)
    current, index = {}, {}
    for path in root.rglob('*.el'):
        if not path.is_file():
            continue
        data = path.read_bytes()
        key = hashlib.sha256(data).hexdigest()
        entry = previous.get(key)
        info = _cached(entry)
        if info is None:
            info = scan_file(path, include_symbols=include_symbols, data=data)
            entry = [info.is_suite, sorted(info.provides), sorted(info.requires),
                     sorted(info.definitions), sorted(info.symbols)]
        index[path] = info
        current[key] = entry
    if cache and current != previous:
        _publish(cache, current)
    return index
