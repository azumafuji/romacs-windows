#!/usr/bin/env python3
"""GNU minibuffer completion in a native --loadup session, in a private compositor.

The session launches with no font override, in a work directory holding
sub/notes.txt.  A private init.el records, when init runs, the completion
options Romacs's defaults gave it (lisp/romacs/completion/romacs-completion-defaults.el) and
defines a probe command that records when it runs.  The defaults display
GNU's readers with `romacs-complete-mode' (lisp/romacs/completion/romacs-complete.el): real
keys drive vertico's UI, whose candidates show in the layer that hosts the
minibuffer, TAB inserts the selected candidate and Return exits with it.
Every prompt's first command records the root window's height, which must
be the frame's whole height before, during and after each prompt: no row
is kept for the minibuffer.  Each prompt also records the panel's place:
--position sets `romacs-complete-position' and must move the panel and
nothing else.  The panel stays centred across the frame, narrower than it,
rounded, its input on its top edge, and at `bottom' it ends above the
mode line of the window the prompt was entered from.  --size sets the
output's size.

With --fido the init turns the mode off and `fido-vertical-mode' on, as a
user's init may, and the same keys drive icomplete's fido-vertical display:

- M-x with a few letters shows the vertical candidate list in a grown
  mini-window, TAB force-completes the selected command, Return runs it;
- C-x C-f with completion of sub/n to sub/notes.txt, TAB, Return
  visits the file;
- C-x b finds agent buffers even with a competing prefix match. TAB takes
  the selected agent buffer and Return switches to it.

Each state is captured as a screenshot and as the prompt's minibuffer text.
labwc, wlr-randr, wtype and grim come from PATH (the gate's headless tools).
ROMACS_HARNESS_WLR_ENV (KEY=VALUE ...) is passed to the compositor alone,
to run it on a real GPU.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import time

import fileio_live as fio
import find_file_live as ff
import live_oracle as live

INIT = live.WRITE_WHOLE + '''(live-write-whole
 (prin1-to-string
  (list completion-styles completion-auto-select completion-auto-help completions-format
        completions-sort completions-max-height completion-ignore-case
        icomplete-compute-delay icomplete-delay-completions-threshold
        completion-category-overrides completion-category-defaults fido-vertical-mode romacs-complete-mode
        (lookup-key icomplete-fido-mode-map (kbd "TAB"))))
 {defaults})
(get-buffer-create "*agent: alpha*")
(get-buffer-create "*agent: beta*")
(get-buffer-create "agent-log")
(defun romacs-live-completion-probe ()
  "Record that M-x ran this command."
  (interactive)
  (live-write-whole "ran" {probe}))
'''
# Appended unless --fido: the root window's height against the frame's,
# recorded at init and in each prompt.
LAYER_INIT = '''(defun romacs-live-root-height (where)
  (let ((frame (window-frame (minibuffer-selected-window))))
    (write-region (format "%S\n" (list where (window-pixel-height (frame-root-window frame))
                                        (frame-text-height frame)
                                        (frame-visible-p (romacs--minibuffer-host))))
                  nil {heights} t 'quiet)))
(romacs-live-root-height 'init)
(add-hook 'minibuffer-setup-hook (lambda () (romacs-live-root-height 'prompt)))
(setopt romacs-complete-position '{position})
(defun romacs-live-panel ()
  (when-let* ((window (minibuffer-selected-window)))
    (let* ((host (romacs--minibuffer-host)) (root (frame-parent host))
           (border (frame-parameter host 'child-frame-border-width)) (ch (frame-char-height root))
           (mini (minibuffer-window root)))
      (write-region (format "%S\n" (list (car (frame-position host)) (cdr (frame-position host))
                                         (frame-pixel-width host) (frame-pixel-height host)
                                         (frame-native-width root) (frame-native-height root)
                                         (- (nth 3 (window-edges window nil nil t)) (window-mode-line-height window)
                                            (window-bottom-divider-width window))
                                         (- (window-pixel-top mini) (cdr (frame-position host)) border)
                                         (let ((radius (frame-parameter host 'romacs-layer-radius)))
                                           ;; t is the style's.
                                           (if (eq radius t) (plist-get romacs-style--resolved :radius-layer) radius))
                                         (+ (* romacs-complete-count ch) (window-pixel-height mini) (* 2 border)) ch))
                    nil {panels} t 'quiet))))
(add-hook 'minibuffer-setup-hook (lambda () (run-with-idle-timer 0.3 nil #'romacs-live-panel)))
(add-hook 'minibuffer-exit-hook (lambda () (run-at-time 0 nil #'romacs-live-root-height 'exit)))
(setopt romacs-complete-file-preview t)
(defun romacs-live-record-file-preview ()
  (let* ((layer (seq-find (lambda (layer)
                            (equal (buffer-name (plist-get layer :buffer)) " *romacs-complete-preview*"))
                          (romacs-layers)))
         (image (when layer
                  (with-current-buffer (plist-get layer :buffer)
                    (get-text-property (point-min) 'display)))))
    (live-write-whole (or (plist-get (cdr image) :file) "hidden") {preview})))
(add-hook 'minibuffer-setup-hook
          (lambda () (add-hook 'post-command-hook #'romacs-live-record-file-preview 90 t)))
(add-hook 'minibuffer-exit-hook #'romacs-live-record-file-preview 90)
(add-hook 'window-size-change-functions
          (lambda (_frame) (when (active-minibuffer-window) (romacs-live-record-file-preview))) 90)
'''

EXPECTED_DEFAULTS = ('((fzf) t visible one-column historical 20 t 0.15 400 '
                     'nil nil nil t icomplete-force-complete)')
AGENT_BUFFERS = ('*agent: alpha*', '*agent: beta*', 'agent-log')
# Appended for --fido: GNU's fido-vertical display instead of the layer.
FIDO_INIT = '(romacs-complete-mode -1)\n(fido-vertical-mode 1)\n'


def parse(line):
    """A JSON diagnostic line as a dict, else an empty one."""
    try:
        return json.loads(line) if line.startswith('{') else {}
    except json.JSONDecodeError:
        return {}


def default_ui(report, keys, minibuffer, shown, selected, probe, work, timeout, process):
    """M-x, C-x C-f and C-x b through the defaults' fido-vertical display."""
    # M-x: the vertical list, TAB, Return.
    keys('-M', 'alt', 'x', '-m', 'alt')
    fio.wait(lambda: 'M-x' in minibuffer(), timeout, 'M-x prompt', process)
    keys('romacs-live-com')
    shown('mx-list', 'M-x candidates',
          lambda m: 'M-x romacs-live-com' in m and '\nromacs-live-completion-probe' in m)
    keys('-k', 'Tab')
    shown('mx-tab', 'M-x force-completed', lambda m: 'M-x romacs-live-completion-probe ' in m)
    keys('-k', 'Return')
    fio.wait(probe.exists, timeout, 'the probe command ran', process)
    report['checks'].append({'mx_ran': probe.read_text()})

    # C-x C-f: completion of sub/n.
    keys('-M', 'ctrl', 'x', '-m', 'ctrl', '-M', 'ctrl', 'f', '-m', 'ctrl')
    fio.wait(lambda: 'Find file: ' in minibuffer(), timeout, 'find-file prompt', process)
    keys('sub/n')
    shown('ff-list', 'completion of sub/n',
          lambda m: f'Find file: {work}/sub/n' in m and '\nnotes.txt' in m)
    keys('-k', 'Tab')
    shown('ff-tab', 'find-file force-completed', lambda m: f'Find file: {work}/sub/notes.txt' in m)
    keys('-k', 'Return')
    selected('ff-visited', 'notes.txt')

    # C-x b: buffers, the default in the prompt.
    keys('-M', 'ctrl', 'x', '-m', 'ctrl', 'b')
    fio.wait(lambda: 'Switch to buffer (default ' in minibuffer(), timeout, 'switch prompt', process)
    keys('agent')
    shown('cxb-list', 'buffer candidates', lambda m: '): agent' in m and all(name in m for name in AGENT_BUFFERS))
    keys('al')
    keys('-k', 'Tab')
    shown('cxb-tab', 'buffer force-completed', lambda m: '): *agent: alpha*' in m)
    keys('-k', 'Return')
    selected('cxb-switched', '*agent: alpha*')


def check_panels(recorded, position):
    """Each recorded panel is the same panel at POSITION: centred, narrower
    than the frame, rounded, its input on its top edge, and placed at its
    tallest: in the frame's top third at `top', centred within a line at
    `center', and at `bottom' ending at least a line above the selected
    window's mode line, and within a line of that. Child frames are
    placed in the frame's native pixels, so those are the frame's size
    and the mode line's top here."""
    for left, top, width, height, frame_width, frame_height, mode_line, input_offset, radius, tallest, line in recorded:
        centred = abs(2 * left + width - frame_width) <= 1
        vertical = {'top': top < frame_height / 3,
                    'center': abs(2 * top + tallest - frame_height) <= line,
                    'bottom': mode_line - 2 * line <= top + tallest and top + height <= mode_line - line,
                    }[position]
        if not (centred and width < frame_width and input_offset == 0 and radius == 8 and vertical):
            raise AssertionError(f'the panel at {position} must be centred, narrower than the frame, '
                                 f'rounded, input on top and placed: {recorded}')


def every_prompt_exited(heights):
    """Whether the HEIGHTS file records an exit for every prompt it records."""
    starts = [line.split()[0] for line in heights.read_text().splitlines() if line.strip()] if heights.exists() else []
    return starts.count('(prompt') > 0 and starts.count('(exit') == starts.count('(prompt')


def file_preview(keys, layer, work, timeout, process, output, env, report, size):
    """The regular file prompt previews an image in the visited file's directory."""
    record = work / 'preview-state'
    image = work / 'sub' / 'preview$.svg'

    def shown():
        return record.read_text() if record.exists() else ''

    keys('-M', 'ctrl', 'x', '-m', 'ctrl', '-M', 'ctrl', 'f', '-m', 'ctrl')
    fio.wait(lambda: 'Find file: ' in layer()[0], timeout, 'file preview prompt', process)
    keys('preview$$.s')
    fio.wait(lambda: shown() == str(image), timeout, 'selected image preview', process)
    fio.shot(output / 'file-preview.png', env, report)
    def resize(mode):
        subprocess.run([live.RANDR, '--output', 'HEADLESS-1', '--custom-mode', mode],
                       env=env, check=True, timeout=20)

    resize(f"720x{size.split('x')[1]}")
    fio.wait(lambda: shown() == 'hidden', timeout, 'preview hidden on resize without input', process)
    resize(size)
    fio.wait(lambda: shown() == str(image), timeout, 'preview restored on resize without input', process)
    keys('-k', 'Tab', '-k', 'BackSpace', '-k', 'BackSpace', '-k', 'BackSpace', 'txt')
    fio.wait(lambda: layer()[0].endswith('preview$$.txt') and shown() == 'hidden',
             timeout, 'preview hidden on a text file', process)
    keys('-k', 'BackSpace', '-k', 'BackSpace', '-k', 'BackSpace', 'svg')
    fio.wait(lambda: shown() == str(image), timeout, 'image preview restored', process)
    keys('-M', 'ctrl', 'g', '-m', 'ctrl')
    fio.wait(lambda: shown() == 'hidden', timeout, 'image preview hidden after quit', process)
    report['checks'].append({'file_preview': 'escaped name, resize without input, text selection and quit'})


def romacs_complete(report, keys, layer, selected, probe, heights, work, timeout, process, output, env, position, size):
    """M-x, C-x C-f and C-x b through `romacs-complete-mode'."""
    def shown(name, what, test):
        fio.wait(lambda: test(*layer()), timeout, what, process)
        time.sleep(.5)
        fio.shot(output / f'{name}.png', env, report)
        mini, rows = layer()
        report['captures'].append({'name': name, 'minibuffer': mini, 'rows': rows})

    keys('-M', 'alt', 'x', '-m', 'alt')
    fio.wait(lambda: 'M-x' in layer()[0], timeout, 'M-x prompt', process)
    keys('romacs-live-com')
    shown('mx-list', 'M-x candidates in the layer',
          lambda m, rows: m.endswith('M-x romacs-live-com') and 'romacs-live-completion-probe' in rows)
    keys('-k', 'Tab')
    shown('mx-tab', 'M-x candidate inserted', lambda m, rows: m.endswith('M-x romacs-live-completion-probe'))
    keys('-k', 'Return')
    fio.wait(probe.exists, timeout, 'the probe command ran', process)
    report['checks'].append({'mx_ran': probe.read_text()})

    keys('-M', 'ctrl', 'x', '-m', 'ctrl', '-M', 'ctrl', 'f', '-m', 'ctrl')
    fio.wait(lambda: 'Find file: ' in layer()[0], timeout, 'find-file prompt', process)
    keys('sub/n')
    # A file candidate's row is its name, then its directory.
    shown('ff-list', 'completion of sub/n in the layer',
          lambda m, rows: m.endswith(f'Find file: {work}/sub/n') and 'notes.txt' in rows)
    keys('-k', 'Tab')
    shown('ff-tab', 'find-file candidate inserted', lambda m, rows: m.endswith(f'Find file: {work}/sub/notes.txt'))
    keys('-k', 'Return')
    selected('ff-visited', 'notes.txt')
    file_preview(keys, layer, work, timeout, process, output, env, report, size)

    keys('-M', 'ctrl', 'x', '-m', 'ctrl', 'b')
    fio.wait(lambda: 'Switch to buffer (default ' in layer()[0], timeout, 'switch prompt', process)
    keys('agent')
    shown('cxb-list', 'buffer candidates in the layer', lambda m, rows: m.endswith('): agent') and all(name in rows for name in AGENT_BUFFERS))
    keys('al')
    keys('-k', 'Tab')
    shown('cxb-tab', 'buffer candidate inserted', lambda m, rows: m.endswith('): *agent: alpha*'))
    keys('-k', 'Return')
    selected('cxb-switched', '*agent: alpha*')

    # C-g leaves the prompt and hides its layer.
    keys('-M', 'alt', 'x', '-m', 'alt')
    fio.wait(lambda: 'M-x' in layer()[0], timeout, 'M-x prompt again', process)
    keys('-M', 'ctrl', 'g', '-m', 'ctrl')
    # The quit's exit record is written once its prompt has gone: wait for it,
    # not for a fixed time a loaded host can outrun.
    fio.wait(lambda: every_prompt_exited(heights), timeout, "the quit prompt's exit record", process)
    fio.shot(output / 'quit.png', env, report)
    recorded = heights.read_text().splitlines()
    report['checks'].append({'root_heights': recorded})
    prompts = [line.split() for line in recorded if line.startswith(('(prompt', '(exit'))]
    exits = [p for p in prompts if p[0] == '(exit']
    if (len(exits) < 4 or any(p[3] != 'nil)' for p in exits)
            or any(height != frame for _, height, frame, _ in prompts) or len({p[1] for p in prompts}) != 1):
        raise AssertionError(f'the root window must keep the frame height and the layer hide on exit: {recorded}')
    panels = [[int(n) for n in line.strip('()').split()] for line in (work / 'panels.el').read_text().splitlines()]
    report['checks'].append({'panels': panels})
    # The last prompt quits before its record.
    if len(panels) < 3:
        raise AssertionError(f'every prompt must record its panel: {panels}')
    check_panels(panels, position)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True)
    parser.add_argument('--output', required=True)
    parser.add_argument('--timeout', type=float, default=120)
    parser.add_argument('--fido', action='store_true')
    parser.add_argument('--position', choices=('top', 'center', 'bottom'), default='top')
    parser.add_argument('--size', default='1280x800', help='the output size, WIDTHxHEIGHT')
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    output = Path(args.output).resolve()
    output.mkdir(parents=True, exist_ok=True)
    report = {'binary': str(binary), 'binary_sha256': hashlib.sha256(binary.read_bytes()).hexdigest(),
              'status': 'FAIL', 'captures': [], 'checks': []}
    paths = {}

    def prepare(s):
        (s.work / 'sub').mkdir(parents=True)
        (s.work / 'sub' / 'notes.txt').write_text('Notes reached by file completion.\n')
        (s.work / 'sub' / 'preview$.txt').write_text('A file without an image preview.\n')
        (s.work / 'sub' / 'preview$.svg').write_text(
            '<svg xmlns="http://www.w3.org/2000/svg" width="200" height="150">'
            '<rect width="200" height="150" fill="#186a95"/>'
            '<circle cx="100" cy="75" r="45" fill="#ffe498"/></svg>\n')
        paths.update(defaults=s.work / 'defaults.el', probe=s.work / 'probe', heights=s.work / 'heights.el')
        (s.home / 'config/romacs/init.el').write_text(INIT.format(
            defaults=json.dumps(str(paths['defaults'])), probe=json.dumps(str(paths['probe'])))
            + (FIDO_INIT if args.fido else LAYER_INIT.format(heights=json.dumps(str(paths['heights'])), position=args.position,
                                                             panels=json.dumps(str(s.work / 'panels.el')),
                                                             preview=json.dumps(str(s.work / 'preview-state')))))

    # The compositor's own renderer on a real GPU (gles2), when asked.
    wlr = dict(pair.split('=', 1) for pair in os.environ.get('ROMACS_HARNESS_WLR_ENV', '').split())

    with live.session(binary, output, prefix='completion-live-', size=args.size, prepare=prepare, report=report, compositor_env=wlr) as live_session:
        process, env, log_path, root, work, home = (live_session.process, live_session.env, live_session.log, live_session.root,
                                                   live_session.work, live_session.home)
        defaults, probe, heights = paths['defaults'], paths['probe'], paths['heights']
        # Only the private compositor: no X display, no launch font.
        assert not any(key in env for key in ('DISPLAY', 'ROMACS_GUI_FONT', 'ROMACS_GUI_FONT_SIZE')), env
        socket = root / env['WAYLAND_DISPLAY']
        report['display'] = {'WAYLAND_DISPLAY': env['WAYLAND_DISPLAY'], 'socket': str(socket),
                             'socket_in_private_root': socket.is_socket()}

        def minibuffer():
            rows = ff.current_rows(log_path.read_text(errors='replace'))
            return rows[0] if len(rows) == 1 and rows[0] is not None else ''

        def layer():
            """The minibuffer text and the candidate rows of the last prompt paint."""
            paints = [r for r in map(parse, log_path.read_text(errors='replace').split('\n')) if r.get('diagnostic') == 'prompt-paint']
            if not paints:
                return '', []
            last = paints[-1]
            rows = [text for child in last.get('layers', []) for text in child]
            return last.get('minibuffer') or '', '\n'.join(rows).split('\n') if rows else []

        def keys(*parts):
            subprocess.run(['wtype', '-d', '60', *parts], env=env, check=True, timeout=20)

        def shown(name, what, test):
            """Wait until the prompt shows TEST, then capture it as NAME."""
            fio.wait(lambda: test(minibuffer()), args.timeout, what, process)
            time.sleep(.5)
            fio.shot(output / f'{name}.png', env, report)
            report['captures'].append({'name': name, 'minibuffer': minibuffer()})

        def mode_lines():
            scene = fio.last_scene(log_path.read_text(errors='replace'))
            by_y = {}
            for glyph in (scene or {}).get('glyphs', []):
                # A pane's header, else its mode line (VM2-PANE-HEADER).
                if glyph['role'] in ('ModeLine', 'TabLine'):
                    by_y.setdefault(glyph['y'], []).append((glyph['x'], glyph['char']))
            return [''.join(c for _, c in sorted(row)) for _, row in sorted(by_y.items())]

        def selected(name, buffer):
            """Wait until a mode line names BUFFER, then capture it as NAME."""
            fio.wait(lambda: any(buffer in row for row in mode_lines()), args.timeout, f'{buffer} shown', process)
            time.sleep(.5)
            fio.shot(output / f'{name}.png', env, report)
            report['captures'].append({'name': name, 'mode_lines': mode_lines()})

        fio.wait(defaults.exists, args.timeout, 'init.el after --loadup', process)
        at_init = defaults.read_text()
        report['checks'].append({'defaults_at_init': at_init})
        if at_init != EXPECTED_DEFAULTS:
            raise AssertionError(f'defaults at init: {at_init}, expected {EXPECTED_DEFAULTS}')
        fio.wait(lambda: ff.current_rows(log_path.read_text(errors='replace')), args.timeout, 'first frame', process)
        time.sleep(1)
        if not args.fido:
            romacs_complete(report, keys, layer, selected, probe, heights, work, args.timeout, process, output, env,
                            args.position, args.size)
        else:
            default_ui(report, keys, minibuffer, shown, selected, probe, work, args.timeout, process)
        report['status'] = 'PASS'
    print(report['status'])
    return 0 if report['status'] == 'PASS' else 1


if __name__ == '__main__':
    raise SystemExit(main())
