#!/usr/bin/env python3
"""Where each primitive is declared, read from the source when asked.

Find `defsubr!` in crates/romacs-vm/src/prims/ and the ordered `legacy!`
table in legacy_prim/registry.rs. With names, print declaration records as
JSON. Without names, print counts. Lisp and runtime registrations are
outside this index.
"""
from __future__ import annotations
import argparse
from collections.abc import Iterator
import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
VM = ROOT / 'crates/romacs-vm/src'


def legacy_rows(src: pathlib.Path) -> Iterator[tuple[pathlib.Path, int, str, str]]:
    """Yield source file, line, name and variant for each legacy declaration."""
    source = src / 'legacy_prim/registry.rs'
    if source.is_file():
        text = source.read_text()
        table = re.search(r'^legacy!\s*\{(.*?)^\}', text, re.M | re.S)
        # Older merge bases kept the arities in a second table.
        row = re.compile(
            r'^[ \t]*(?P<variant>\w+)\s*=\s*"(?P<name>[^"]+)"\s*,'
            r'(?:\s*\(\s*\d+\s*,\s*(?:None|Some\(\d+\))\s*\)\s*;)?', re.M)
    else:
        # The ratchet reads pre-move merge bases with the same checker.
        source = src / 'lib.rs'
        text = source.read_text()
        table = re.search(r'const PRIMITIVES:\s*&\[\(&str,\s*Primitive\)\]\s*=\s*&\[(.*?)\n\];', text, re.S)
        row = re.compile(r'\(\s*"(?P<name>[^"]+)"\s*,\s*Primitive::(?P<variant>\w+)\s*,?\s*\)')
    if table is None:
        raise ValueError(f'legacy primitive table not found in {source}')
    if source.name == 'registry.rs':
        residue = re.sub(r'//[^\n]*', '', row.sub('', table[1]))
        if residue.strip():
            raise ValueError(f'unrecognized legacy primitive declaration in {source}')
    for match in row.finditer(table[1]):
        line = text.count('\n', 0, table.start(1) + match.start('name')) + 1
        yield source, line, match['name'], match['variant']


def primitives(src: pathlib.Path = VM) -> dict[str, dict[str, str]]:
    """{name: declaration record} for both routes in the source tree SRC."""
    rel = lambda path: path.relative_to(src.parents[2]).as_posix()  # noqa: E731
    entries = {}
    for source, line, name, variant in legacy_rows(src):
        if name in entries:
            raise ValueError('duplicate primitive: ' + name)
        entries[name] = {
            'name': name, 'implementation': 'vm2',
            'variant': 'Primitive::' + variant,
            'registered_at': f'{rel(source)}:{line}',
        }
    if not entries:
        raise ValueError('legacy primitive source index is empty')
    declaration = re.compile(r'^[ \t]*defsubr!\s*\{\s*name\s*=\s*"([^"]+)"', re.M)
    declarations = 0
    for source in sorted((src / 'prims').rglob('*.rs')):
        text = source.read_text()
        for match in declaration.finditer(text):
            name = match[1]
            if name in entries:
                raise ValueError('duplicate primitive: ' + name)
            entries[name] = {
                'name': name, 'implementation': 'vm2',
                'registered_at': f'{rel(source)}:{text[:match.start()].count(chr(10)) + 1}',
            }
            declarations += 1
        if len(re.findall(r'^[ \t]*defsubr!\s*\{', text, re.M)) != len(list(declaration.finditer(text))):
            raise ValueError('unrecognized primitive declaration in ' + rel(source))
    if not declarations:
        raise ValueError('defsubr! primitive source index is empty')
    return dict(sorted(entries.items()))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('names', nargs='*')
    args = parser.parse_args()
    entries = primitives()
    for name in args.names:
        print(json.dumps(entries.get(name, {'name': name, 'status': 'not found in source declarations'}),
                         ensure_ascii=False))
    if not args.names:
        legacy = sum(1 for e in entries.values() if 'variant' in e)
        print(f'{len(entries)} primitives: {len(entries) - legacy} defsubr!, {legacy} legacy')
    return 0


if __name__ == '__main__':
    sys.exit(main())
