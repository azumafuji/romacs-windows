#!/usr/bin/env python3
"""Real Wayland pointer clicks, wheel detents and touchpad scrolling against the GNU fixture."""

import argparse
import json
import os
from pathlib import Path
import re
import signal
import struct
import sys
import time

import parity_live
from model_live import Pointer

HERE = Path(__file__).resolve().parent
INIT = f"""
(setq inhibit-startup-screen t initial-scratch-message nil)
(load {parity_live.lisp_string(str(HERE / "wheel_fixture.el"))} nil t)
(load {parity_live.lisp_string(str(parity_live.PROBE))} nil t)
(defvar wheel-live-fenced nil)
(defun wheel-live-fence () (interactive) (setq wheel-live-fenced t))
(global-set-key [f12] #'wheel-live-fence)
(with-temp-file (expand-file-name "alive" parity-probe-dir)
  (insert (number-to-string (float-time))))
"""


def pointer_position(engine):
    value = engine.ask("(prin1-to-string (cdr (mouse-pixel-position)))")
    if pair := re.fullmatch(r"\((-?\d+) \. (-?\d+)\)", value):
        return tuple(map(int, pair.groups()))


def put_pointer(engine, pointer):
    # Calibrate the compositor's origin against the actual client surface.
    pointer.move(300, 220)
    first = parity_live.wait(lambda: pointer_position(engine), 5, "pointer enters editor")
    pointer.move(320, 240)
    x0, y0 = parity_live.wait(
        lambda: pos if (pos := pointer_position(engine)) and pos != first else None,
        5, "pointer moves inside editor",
    )
    x, y = engine.ask("(wheel-fixture-coordinates 'plain)")
    xy = (320 + x - x0, 240 + y - y0)
    pointer.move(*xy)
    parity_live.wait(lambda: pointer_position(engine) == (x, y), 5, "pointer reaches test glyph")
    return xy


def fence(engine, pointer):
    # Drain Wayland pointer packets before sending the keyboard fence.
    pointer.send(1, 0, struct.pack("<I", 6))
    for _ in pointer.events(6):
        pass
    engine.keys(("-k", "F12"))
    parity_live.wait(lambda: engine.ask("wheel-live-fenced"), 5, "native keyboard fence")


def finger_scroll(engine):
    """Small Wayland finger deltas must add up to visible downward scrolling."""
    engine.ask("(wheel-fixture-setup 'single)")
    engine.ask("(setq wheel-live-fenced nil)")
    pointer = Pointer(engine.env)
    pointer.sock.settimeout(5)
    try:
        put_pointer(engine, pointer)
        for _ in range(10):
            pointer.send(5, 5, struct.pack("<I", 1))  # axis_source: finger
            pointer.send(5, 3, struct.pack("<IIi", int(time.time() * 1000) & 0xffffffff, 0, 12 * 256))
            pointer.send(5, 4)  # frame
            time.sleep(.015)
        pointer.send(5, 5, struct.pack("<I", 1))
        pointer.send(5, 6, struct.pack("<II", int(time.time() * 1000) & 0xffffffff, 0))  # axis_stop
        pointer.send(5, 4)
        fence(engine, pointer)
        assert engine.ask("(> (window-start wheel-fixture-target) 1)"), "finger scroll left the first line visible"
    finally:
        pointer.sock.close()


def chat_wheel(engine):
    # The chat has no GNU counterpart: one notch scrolls one screen line,
    # as it does in the fixture's plain buffer.
    expected = engine.ask("(prin1-to-string (wheel-fixture-chat-setup))")
    engine.ask("(setq wheel-live-fenced nil)")
    pointer = Pointer(engine.env)
    pointer.sock.settimeout(5)
    try:
        put_pointer(engine, pointer)
        pointer.wheel(1)
        fence(engine, pointer)
    finally:
        pointer.sock.close()
    return {"gnu": expected, "romacs": engine.ask("(prin1-to-string (wheel-fixture-chat-result))")}


def run(engine):
    capture = json.loads((HERE / "wheel_oracle.json").read_text())
    expected = capture["commands"] | {
        "single/2-notches": capture["regressions"]["single/2-notches-state"],
    }
    results = {}
    for layout, action in (("single", "wheel-down"), ("below", "wheel-down"), ("below", "click"), ("single", "2-notches")):
        engine.ask(f"(wheel-fixture-setup '{layout})")
        assert engine.ask("(prin1-to-string (wheel-fixture-state))") == "(origin 1 1 1)", layout
        engine.ask("(setq wheel-live-fenced nil)")
        pointer = Pointer(engine.env)
        pointer.sock.settimeout(5)
        try:
            xy = put_pointer(engine, pointer)
            if action == "click":
                pointer.click(*xy)
            else:
                pointer.wheel(1)
                if action == "2-notches":
                    time.sleep(.035)
                    pointer.wheel(1)
            fence(engine, pointer)
        finally:
            pointer.sock.close()
        case = f"{layout}/{action}"
        actual = engine.ask("(prin1-to-string (wheel-fixture-result))")
        results[case] = {"gnu": expected[case], "romacs": actual}
    finger_scroll(engine)
    results["chat/wheel-down"] = chat_wheel(engine)
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--romacs", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--work", type=Path, default=Path(os.environ.get("TMPDIR", "/tmp")))
    parser.add_argument("--tools", default=parity_live.TOOLS)
    args = parser.parse_args()
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    args.output.mkdir(parents=True)
    root, home, env = parity_live.private_tree("romacs", args.work, args.tools, prefix="wh-")
    engine = parity_live.romacs_engine(str(args.romacs.resolve()), root, home, env, INIT, None,
                                       20, args.tools)
    try:
        results = run(engine)
    finally:
        engine.stop()
    (args.output / "report.json").write_text(json.dumps(results, indent=2) + "\n")
    failures = [f"{case}: expected GNU {row['gnu']}, got {row['romacs']}"
                for case, row in results.items() if row["gnu"] != row["romacs"]]
    assert not failures, "\n".join(failures)


if __name__ == "__main__":
    main()
