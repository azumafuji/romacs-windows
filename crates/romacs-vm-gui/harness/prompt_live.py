#!/usr/bin/env python3
"""A prompt read mid-command, on a real (headless) display, keys from a real
Wayland keyboard, against GNU Emacs driven by the SAME keystrokes: the
cursor each editor draws in the minibuffer row.

Both editors run in their own private labwc (WLR_BACKENDS=headless,
WLR_RENDERER=pixman: valid for correctness, not for performance). Keys go
through the compositor's virtual keyboard (wtype), i.e. the editor's native
wl_keyboard path. Each state is captured with grim; a solid cursor block in
its bottom (minibuffer) row is found in the pixels, as GNU's screen has one
while a prompt is active and none once it ended. Romacs's renderer is never its
own oracle. What the prompt and the echo area hold at each step is
command_errors_live.py's `prompt' workflow, read from both editors' state
against pinned GNU: tesseract misread Romacs's glyphs (`"abc"' as `"abC"').

Steps, typed into *scratch* in both editors:
  prompt   (read-from-minibuffer "Name: ")  C-x C-e    -> minibuffer "Name:"
  typed    a b c                                      -> "Name: abc"
  returned RET                                        -> echo "\"abc\""
  quit     (condition-case q (read-from-minibuffer "Q: ") (quit (list 'quit q)))
           C-x C-e z z C-g                            -> echo "(quit (minibuffer-quit))"
"""
import argparse
import json
from pathlib import Path
import subprocess
import time

import live_oracle as live

W, H = 800, 480
FORM1 = '(read-from-minibuffer "Name: ")'
FORM2 = "(condition-case q (read-from-minibuffer \"Q: \") (quit (list 'quit q)))"
# Each state, and whether a prompt is active in it.
ACTIVE = {'prompt': True, 'typed': True, 'returned': False, 'quit-prompt': True, 'quit': False}


def wtype(env, *args):
    subprocess.run(['/usr/bin/wtype', '-d', '40', *args], env=env, check=True, timeout=30)


def bottom_rgb(png: Path, rows: int) -> bytes:
    return subprocess.run(['magick', str(png), '-gravity', 'South', '-crop', f'{W}x{rows}+0+0', '+repage',
                          'rgb:-'], capture_output=True, check=True).stdout


def cursor_block(png: Path, rows: int):
    """Leftmost x of a solid block (>= 5 adjacent columns each inked over
    >= 14 of the bottom ROWS) or None. Editor-neutral: the same rule finds
    GNU's and Romacs's box cursor; no glyph has a column that tall and wide."""
    raw = bottom_rgb(png, rows)
    px = [tuple(raw[i:i + 3]) for i in range(0, len(raw), 3)]
    background = max(set(px), key=px.count)
    ink = lambda p: sum(abs(p[k] - background[k]) for k in range(3)) > 60
    tall = [sum(ink(px[y * W + x]) for y in range(rows)) >= 14 for x in range(W)]
    run = 0
    for x, t in enumerate(tall):
        run = run + 1 if t else 0
        if run >= 5:
            return x - 4
    return None


def cursor_pixels(png: Path, rows: int, rgb=(0x90, 0x99, 0xd9), tol=12) -> int:
    """Pixels of the selected-cursor colour in the bottom ROWS (Romacs's cursor
    is #9099d9, main.rs). GNU's screen shows a cursor in an active minibuffer;
    this checks Romacs draws one too, without trusting Romacs's own diagnostics."""
    raw = subprocess.run(['magick', str(png), '-gravity', 'South', '-crop', f'{W}x{rows}+0+0', '+repage',
                          'rgb:-'], capture_output=True, check=True).stdout
    return sum(1 for i in range(0, len(raw), 3)
               if all(abs(raw[i + k] - rgb[k]) <= tol for k in range(3)))


def wait_prompt(log: Path, text: str, timeout: float, seen: int) -> int:
    """Romacs only: block until a prompt paint showing TEXT has RENDERED: drawn
    as it was painted, or a later `prompt-drawn' (or drawn prompt paint) of
    its presentation or one after it, since the evaluator never waits for
    the renderer. Synchronisation, not evidence."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        lines = log.read_text(errors='replace').splitlines()
        painted = None
        for n, line in enumerate(lines[seen:], seen):
            if not line.startswith('{'):
                continue
            record = json.loads(line)
            if record.get('diagnostic') == 'prompt-paint' and record.get('minibuffer') == text:
                if record.get('drawn'):
                    return n + 1
                painted = record['presentation']
            elif painted is not None and record.get('presentation', 0) >= painted and (
                    record.get('diagnostic') == 'prompt-drawn'
                    or record.get('diagnostic') == 'prompt-paint' and record.get('drawn')):
                return n + 1
        time.sleep(.05)
    raise TimeoutError(f'no prompt paint showing {text!r}')


def command(args, editor: str):
    """EDITOR's program and its arguments."""
    if editor == 'gnu':
        # Blinking off so a capture never lands in the cursor's off phase.
        return '/usr/bin/emacs-32.0.50', ('-Q', '--eval', '(progn (setq inhibit-startup-screen t) (blink-cursor-mode -1))')
    return args.binary, ('--geometry', f'{W}x{H}')


def ready_line(log: Path, timeout: float, proc) -> dict:
    """Romacs's ready reply, the first line it writes to stdout, which shares
    LOG with its stderr."""
    deadline = time.time() + timeout
    while time.time() < deadline and proc.poll() is None:
        for line in log.read_text(errors='replace').splitlines():
            if '"ready":' in line:
                return json.loads(line)
        time.sleep(.05)
    raise TimeoutError('no ready reply')


def run(args, editor: str) -> dict:
    out = args.output / editor
    out.mkdir(parents=True)
    result = {'editor': editor, 'states': {}}
    program, argv = command(args, editor)
    with live.session(program, out, prefix='gpr-', args=argv, size=f'{W}x{H}', log='editor.stderr') as session:
        env, proc, log = session.env, session.process, session.log
        if editor == 'gnu':
            time.sleep(4)
        else:
            ready = ready_line(log, args.timeout, proc)
            assert ready.get('ready') is True, ready
            time.sleep(1)
        result['command'] = [program, *argv]
        seen = 0

        def shot(state, vm_text=None):
            nonlocal seen
            if editor == 'vm2' and vm_text is not None and not args.sleep_sync:
                seen = wait_prompt(log, vm_text, args.timeout, seen)
            else:
                time.sleep(1.2)
            png = out / f'{state}.png'
            time.sleep(args.settle)
            assert proc.poll() is None, f'{editor} exited {proc.returncode} before capture'
            subprocess.run([args.grim, str(png)], env=env, check=True, timeout=10)
            rows = args.gnu_rows if editor == 'gnu' else args.rows
            block = cursor_block(png, rows)
            # Both cursors may blink (Romacs's renderer at 500 ms, GNU's
            # blink-cursor-mode is off here): look across a full period.
            blinks = [block]
            for i in range(4):
                time.sleep(.3)
                extra = out / f'{state}.blink{i}.png'
                subprocess.run([args.grim, str(extra)], env=env, check=True, timeout=10)
                blinks.append(cursor_block(extra, rows))
            seen_block = next((b for b in blinks if b is not None), None)
            result['states'][state] = {'png': png.name, 'cursor_block_x': seen_block,
                                       'cursor_blocks': blinks,
                                       'cursor_px': cursor_pixels(png, rows), 'rows': rows}

        wtype(env, FORM1)
        wtype(env, '-M', 'ctrl', '-k', 'x', '-k', 'e', '-m', 'ctrl')
        shot('prompt', 'Name: ')
        wtype(env, 'abc')
        shot('typed', 'Name: abc')
        wtype(env, '-k', 'Return')
        shot('returned')
        wtype(env, '-k', 'Return')
        wtype(env, FORM2)
        wtype(env, '-M', 'ctrl', '-k', 'x', '-k', 'e', '-m', 'ctrl')
        wtype(env, 'zz')
        shot('quit-prompt', 'Q: zz')
        wtype(env, '-M', 'ctrl', '-k', 'g', '-m', 'ctrl')
        shot('quit')
        result['alive'] = proc.poll() is None
    live.save_json(out / 'result.json', result)
    return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--binary', required=True)
    p.add_argument('--output', type=Path, required=True)
    p.add_argument('--timeout', type=float, default=30)
    p.add_argument('--settle', type=float, default=.3)
    p.add_argument('--rows', type=int, default=26, help='bottom pixel rows read as the minibuffer line')
    p.add_argument('--gnu-rows', type=int, default=19, help="GNU's echo row is shorter (its mode line sits above)")
    p.add_argument('--grim', default='grim')
    p.add_argument('--only', choices=['vm2', 'gnu'])
    p.add_argument('--sleep-sync', action='store_true',
                   help="never read Romacs's diagnostics: settle by time only, so the verdict rests on pixels alone")
    args = p.parse_args(); args.output.mkdir(parents=True, exist_ok=True)
    runs = {e: run(args, e) for e in (['vm2', 'gnu'] if not args.only else [args.only])}
    # An active prompt shows the selected cursor in the minibuffer row; the
    # echo area after the prompt has ended shows none (GNU's screens agree).
    cursor = {}
    for state, active in ACTIVE.items():
        row = {'expected_cursor_in_minibuffer': active}
        for editor, r in runs.items():
            block = r['states'].get(state, {}).get('cursor_block_x')
            row[editor + '_block_x'] = block
            row[editor + '_match'] = (block is not None) == active
        if 'vm2' in runs:
            row['vm2_selected_colour_px'] = runs['vm2']['states'].get(state, {}).get('cursor_px')
        row['match'] = all(row[e + '_match'] for e in runs)
        cursor[state] = row
    summary = {'pass': all(c['match'] for c in cursor.values()), 'cursor': cursor}
    live.save_json(args.output / 'summary.json', summary)
    print(json.dumps(summary, indent=1, ensure_ascii=False))
    return 0 if summary['pass'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
