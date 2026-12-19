#!/usr/bin/env python3
"""Key edges through the real input path, in a private headless labwc.

The init binds `romacs-key-edge' in `special-event-map' to append each
event to ~/edges.log, and F5 to show a "game" buffer whose
`romacs-key-edge-events' is t.  wtype then types w before F5 (no edge:
off by default), and after it w, a bare Control_L, shift+a and C-g.  The
log must hold no edge before F5's mark, then a press and a release for
each of the four, the third's press with shift held and the fourth's with
control, and C-g must still run `keyboard-quit'.

wtype types through a keymap of its own, whose keycodes are no keyboard's
places: every key it types reads as the same physical key, so CODE is not
checked here (render_thread/input/tests.rs checks the table).

usage: key_edges_live.py --binary PATH --output NEW_DIRECTORY [--tools DIR]
"""
import argparse
import os
from pathlib import Path
import subprocess
import sys
import time

import fileio_live as fio
import live_oracle as live

INIT = r'''(setq inhibit-startup-screen t)
(defun edges-note (text) (write-region text nil (expand-file-name "~/edges.log") t 'silent))
(define-key special-event-map [romacs-key-edge]
  (lambda (event) (interactive "e") (edges-note (format "%S\n" event))))
(global-set-key [f5] (lambda () (interactive)
  (switch-to-buffer (get-buffer-create "game"))
  (setq romacs-key-edge-events t)
  (edges-note "on\n")))
(advice-add 'keyboard-quit :before (lambda (&rest _) (edges-note "quit\n")))
(add-hook 'emacs-startup-hook (lambda () (edges-note "ready\n")))
'''

# After F5's mark: (PRESSED MODIFIERS) of each edge, CODE aside.
EXPECTED = [('t', 'nil'), ('nil', 'nil'), ('t', 'nil'), ('nil', 'nil'),
            ('t', '(shift)'), ('nil', '(shift)'), ('t', '(control)'), ('nil', '(control)')]


def run(binary, output, tools, timeout):
    with live.session(binary, output, prefix='ke-', init=INIT, tools=tools) as s:
        log = s.home / 'edges.log'
        lines = lambda: log.read_text().splitlines() if log.exists() else []
        def keys(*parts):
            subprocess.run([fio_tool('wtype', s.env), '-d', '20', *parts], env=s.env, check=True, timeout=30)
            time.sleep(.3)
        fio.wait(lambda: 'ready' in lines(), timeout, 'startup', s.process)
        keys('-k', 'w')
        keys('-k', 'F5')
        fio.wait(lambda: 'on' in lines(), timeout, 'the game buffer', s.process)
        time.sleep(.5)
        keys('-k', 'w')
        keys('-P', 'Control_L', '-p', 'Control_L')
        keys('-M', 'shift', '-k', 'a', '-m', 'shift')
        keys('-M', 'ctrl', '-k', 'g', '-m', 'ctrl')
        fio.wait(lambda: 'quit' in lines(), timeout, 'C-g', s.process)
        found = lines()
    print('\n'.join(found))
    before = found[:found.index('on')]
    assert not any('romacs-key-edge' in line for line in before), f'an edge before the buffer asked: {before}'
    after = [edge(line) for line in found[found.index('on') + 1:] if line != 'quit']
    assert after == EXPECTED, f'after the buffer asked: {after}'
    print('key edges: ok')


def edge(line):
    """(PRESSED MODIFIERS) of LINE, a printed `(romacs-key-edge CODE PRESSED REPEAT MODIFIERS)'."""
    assert line.startswith('(romacs-key-edge "') and line.endswith(')'), line
    pressed, repeat, modifiers = line[line.index('" ') + 2:-1].split(' ', 2)
    assert repeat == 'nil', line
    return (pressed, modifiers)


def fio_tool(name, env):
    found = subprocess.run(['sh', '-c', f'command -v {name}'], env=env, capture_output=True, text=True).stdout.strip()
    if not found:
        sys.exit(f'{name} not on PATH')
    return found


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--binary', required=True)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--tools', default=os.environ.get('ROMACS_DISPLAY_TOOLS'))
    parser.add_argument('--timeout', type=float, default=60)
    args = parser.parse_args()
    args.output.mkdir(parents=True)
    run(args.binary, args.output, args.tools, args.timeout)


if __name__ == '__main__':
    main()
