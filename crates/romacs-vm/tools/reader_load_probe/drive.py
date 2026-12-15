#!/usr/bin/env python3
"""Feed each GNU-read top-level form of FILE to one Romacs --eval-stream session.
Report the accepted count, first failure and error histogram for each file."""
import argparse
import collections
import json
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from bench import gnu


def probe(path, forms, process):
    text = path.read_text(encoding='utf-8')
    ok = 0
    first = died = None
    hist = collections.Counter()
    heads_fail = collections.Counter()
    for i, form in enumerate(forms):
        src = text[form['s'] - 1:form['e'] - 1]
        process.stdin.write(json.dumps({'source': src}) + '\n')
        process.stdin.flush()
        line = process.stdout.readline()
        if not line:
            died = (i, form['head'], text.count('\n', 0, form['s']) + 1)
            break
        reply = json.loads(line)
        if 'error' in reply:
            hist[reply['error'][:60]] += 1
            heads_fail[form['head']] += 1
            if first is None:
                first = (i, form['head'], reply['error'][:120], text.count('\n', 0, form['s']) + 1)
        else:
            ok += 1
    print(f"== {path.name}: accepted {ok}/{len(forms)} top-level forms")
    if first:
        print(f"   first failure: form#{first[0]} ({first[1]}) line {first[3]}: {first[2]}")
    if died:
        print(f"   Romacs closed its output at form#{died[0]} ({died[1]}) line {died[2]}. Remaining forms were not attempted.")
    elif not first:
        print("   no failure")
    print("   errors:", dict(hist.most_common(6)))
    print("   failing heads:", dict(heads_fail.most_common(8)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', metavar='ROMACS_BIN', help='path to romacs-vm')
    parser.add_argument('files', type=Path, nargs='+')
    parser.add_argument('--output-dir', type=Path, default=HERE, help='where to keep form spans and stderr')
    args = parser.parse_args()
    oracle = gnu()
    for path in args.files:
        spans = args.output_dir / (path.name + '.forms')
        subprocess.run([oracle, '-Q', '--batch', '-l', HERE / 'split.el', path, spans], check=True)
        forms = [json.loads(line) for line in spans.read_text().splitlines()]
        with (args.output_dir / (path.name + '.stderr')).open('w') as errors:
            with subprocess.Popen([args.binary, '--eval-stream'], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=errors, text=True, bufsize=1) as process:
                probe(path, forms, process)


if __name__ == '__main__':
    main()
