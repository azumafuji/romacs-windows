#!/usr/bin/env python3
"""Extract literal Lisp from inherited test crates; no old runtime is used.
This counts Lisp-looking Rust string literals, not generated expressions or test
cases. Expected-output strings beginning with a quote are excluded. Rust format!
placeholders are retained, never guessed/substituted. Every rejection is saved.
"""
import argparse
import collections
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
from bench import gnu, gnu_version

CRATES = ('romacs-oracle-tests', 'romacs-melpa-tests')
TOKEN = re.compile(r'//[^\n]*|/\*.*?\*/|r(\#*)".*?"\1|"(?:\\.|[^"\\])*"', re.S)

def decode(token):
    if token.startswith('r'):
        hashes = token.index('"') - 1
        return token[hashes + 2:-(hashes + 1)]
    body = token[1:-1]
    def escape(m):
        s = m.group(0)[1:]
        if s.startswith('u{'):
            return chr(int(s[2:-1].replace('_', ''), 16))
        if s.startswith('x'):
            return chr(int(s[1:], 16))
        if s[0] in '\n\r':
            return ''
        return {'n': '\n', 'r': '\r', 't': '\t', '0': '\0', '\\': '\\', '"': '"', "'": "'"}[s]
    return re.sub(r'\\(?:u\{[0-9a-fA-F_]+\}|x[0-9a-fA-F]{2}|\r?\n\s*|.)', escape, body)

def corpus(root):
    rows = []
    for crate in CRATES:
        directory = root / 'crates' / crate
        start = len(rows)
        for path in sorted(directory.rglob('*')):
            if path.suffix == '.el':
                rows.append({'crate': crate, 'file': str(path.relative_to(root)), 'line': 1, 'source': path.read_text()})
            elif path.suffix == '.rs':
                text = path.read_text()
                for match in TOKEN.finditer(text):
                    token = match.group()
                    if token.startswith('//') or token.startswith('/*'):
                        continue
                    source = decode(token)
                    if source.lstrip().startswith(('(', '[', "'", '`', ';')):
                        rows.append({'crate': crate, 'file': str(path.relative_to(root)), 'line': text.count('\n', 0, match.start()) + 1, 'source': source})
        if len(rows) == start:
            raise SystemExit(f'no Lisp sources under {directory}, specify the inherited checkout with --root')
    return rows


def summarize(own):
    valid = [r for r in own if r['gnu_valid']]
    supported = [r for r in valid if r['error'] is None]
    blockers = [r for r in valid if r['error']]
    first = dict(blockers[0]) if blockers else None
    if first:
        first['source'] = first['source'][:300]
    return {
        'literal_sources': len(own), 'gnu_valid_sources': len(valid),
        'gnu_valid_fully_accepted': len(supported),
        'gnu_valid_accepted_top_level_forms': sum(r['forms'] for r in supported),
        'gnu_valid_rejected': len(blockers),
        'gnu_invalid_vm_accepted': sum(not r['gnu_valid'] and r['error'] is None for r in own),
        'first_valid_rejection': first,
        'valid_rejection_errors': dict(collections.Counter(r['error'].split(' at byte')[0] for r in blockers)),
    }


def compare(rows, binary, oracle_input):
    process = subprocess.run([binary], input=''.join(json.dumps(r['source']) + '\n' for r in rows),
                             text=True, capture_output=True, check=True)
    replies = [json.loads(line) for line in process.stdout.splitlines()]
    assert len(replies) == len(rows), (len(replies), len(rows))
    for row, reply in zip(rows, replies):
        row.update(reply)
        row['sha256'] = hashlib.sha256(row['source'].encode()).hexdigest()
    # Distinguish intentionally malformed test inputs/templates from actual
    # supported GNU syntax. This is read-only: no corpus expression is evaluated.
    oracle_input.write_text(json.dumps([r['source'] for r in rows]))
    env = dict(os.environ, VM2_CORPUS_INPUT=str(oracle_input))
    oracle = subprocess.run([gnu(), '-Q', '--batch', '-l', Path(__file__).with_name('source_corpus_oracle.el')],
                            env=env, text=True, capture_output=True, check=True)
    answers = json.loads(oracle.stdout)
    assert len(answers) == len(rows)
    for row, (forms, valid, error) in zip(rows, answers):
        row.update(gnu_forms=forms, gnu_valid=valid, gnu_error=error)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--binary', required=True, help='path to the romacs-vm-read streaming reader')
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--root', type=Path, default=Path(__file__).resolve().parents[3],
                        help='checkout containing the inherited test crates')
    args = parser.parse_args()
    gnu_version()
    rows = corpus(args.root)
    compare(rows, args.binary, args.output.with_suffix('.sources.json'))
    summaries = {crate: summarize([r for r in rows if r['crate'] == crate]) for crate in CRATES}
    args.output.write_text(json.dumps({'scope': __doc__, 'summary': summaries, 'rows': rows}, ensure_ascii=False, indent=2) + '\n')
    print(json.dumps(summaries, ensure_ascii=False, indent=2))

if __name__ == '__main__':
    main()
