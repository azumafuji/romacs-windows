# romacs-vm-gui

The Romacs executable runs the editor on Wayland or X11 and runs Lisp
noninteractively with `--batch`.

| Follow | Start here |
|---|---|
| Launch, world images and batch mode | [main.rs](src/main.rs), [startup.rs](src/startup.rs), [world.rs](src/world.rs), [batch.rs](src/batch.rs) |
| A key or pointer event | [native.rs](src/native.rs) translates it for the [Lisp command loop](../../lisp/vm/keyboard.el) |
| A command waiting for input | [prompt.rs](src/prompt.rs), [turn_waits.rs](src/turn_waits.rs) |
| A frame from snapshot to screen | [presentation.rs](src/presentation.rs), [layout](../romacs-layout), [display runtime](../romacs-display-runtime) |

The host and VM share the turn and wait types in `romacs-core`.
The VM publishes owned snapshots through `romacs-layout-input`. The host
runs layout and sends the result to the renderer. The VM has no dependency
on the layout engine or renderer, and layout has no evaluator dependency.
Inspect the runtime dependencies from the repository root with
`cargo tree --locked --offline -e normal -p romacs-vm -p romacs-layout`.

## Test the display

From the repository root, build the host and pixel oracle and check the harness.

```sh
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
cargo test -p romacs-layout --test layout
cargo test -p romacs-vm-gui --test font_diagnostic -- --nocapture
cargo build -p romacs-vm-gui -p romacs-gui-oracle
G1A_ORACLE="$CARGO_TARGET_DIR/debug/romacs-gui-oracle" \
  python3 -m unittest discover -s crates/romacs-vm-gui/harness -p test_live_oracle.py -v
```

The [live harness](harness/live_oracle.py) runs [scene.el](scene.el) in a
private Wayland compositor and submits an edit over the JSON-line test
interface. It needs labwc, wlr-randr, grim, ImageMagick and Liberation Mono.
Use a fresh output directory for each run.

```sh
python3 crates/romacs-vm-gui/harness/live_oracle.py \
  --binary "$CARGO_TARGET_DIR/debug/romacs-vm-gui" \
  --oracle "$CARGO_TARGET_DIR/debug/romacs-gui-oracle" \
  --output "$CARGO_TARGET_DIR/evidence/gui-live"
```

The oracle checks captured pixels before and after the edit, under normal
collection, a low collection threshold and forced collection between snapshot
and paint. It rejects a wrong colour, a one-pixel shift and a missing Delta.
Identical glyphs cannot establish Unicode identity. The synthetic harness
tests exercise the judge alone.
