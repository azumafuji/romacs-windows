# Benchmarks

## Editing at scale

On December 16, 2026 we ran our installed build of Romacs (`a2bcccb6d1b8`),
GNU Emacs 31.1 (native compilation, `-O2`) and Neomacs 0.0.22
(`release-pgo`) on a Ryzen 9 5950X running x86-64 Linux. We picked ordinary
editing operations and pushed the inputs to extremes. We generated the
logs and notebook. The JavaScript comes from Shiki.

Each row in the [five comparisons](../README.md#romacs-vs-other-emacsen)
is one timed pass per editor. We rotated the order, used fresh homes and
`-Q --batch`, and pinned each process to CPU 6 except where noted. We
prepared the buffer with undo initially disabled, loaded packages and ran
GC before starting the clock. We timed the Lisp calls, including the loop,
allocation and any GC, with `current-time`. Input dispatch and redisplay
are separate below. Afterward we checked the answers, buffer sizes and
result hashes across editors.

Here are the elapsed milliseconds before rounding. We divided each peer’s
time by ours. A single pass leaves small differences uncertain.

| Whole batch | Romacs | GNU Emacs | Neomacs |
| --- | ---: | ---: | ---: |
| 48 moves over folds | 0.325631 | 3996.604831 | 5235.806488 |
| 1 Imenu callback | 0.396213 | 2653.809638 | 4426.047230 |
| 64 button jumps | 0.457318 | 2680.231052 | 4106.753710 |
| 3 Org edits and queries | 0.957395 | 8027.270285 | 8060.517179 |
| 64 JSON log jumps and column reads | 0.147577 | 1442.485551 | 9592.836525 |

### Folded logs

Give two headings 250,000 log lines apiece, followed by a summary heading.
Alternate bold and italic on successive lines. Hide each body with one
`invisible` text property, starting at the heading’s newline. With
`truncate-lines` set, call `next-line` twice, reset and repeat for 24 pairs.
Check every landing and the visibility boundaries.
[Romacs follows changes to `invisible`](../crates/romacs-vm/src/motion.rs)
across all those changes to `face`. Strip the faces and GNU wins the same
48 moves in **185 µs**, against our 258 µs and Neomacs’s 412 µs.

<details>
<summary>Try the fold with and without highlighting</summary>

Save this standalone reproduction as `fold.el`. It times the same 48 moves
and checks every landing. The original driver also checked the text and
properties after timing. Change `n` to try a different number of lines per fold.

```elisp
;;; fold.el --- Run with -Q --batch -l fold.el -*- lexical-binding: t; -*-
(require 'cl-lib)
(with-temp-buffer
  (buffer-disable-undo)
  (setq-local truncate-lines t)
  (let* ((n 250000) (styled (not (getenv "PLAIN")))
         (line "14:00:00 INFO worker-01 handled job\n")
         (width (length line))
         (stride (+ (length "* Stage 01\n") (* n width)))
         (expected (list (1+ stride) (1+ (* 2 stride)))))
    (dolist (heading '("* Stage 01\n" "* Stage 02\n"))
      (insert heading)
      (let ((beg (1- (point))) (p (point)) (s line) (left n) chunks)
        (while (> left 0)
          (when (= (logand left 1) 1) (push s chunks))
          (setq left (ash left -1))
          (when (> left 0) (setq s (concat s s))))
        (insert (apply #'concat chunks))
        (when styled
          (dotimes (i n)
            (put-text-property p (+ p width) 'face (if (zerop (% i 2)) 'bold 'italic))
            (setq p (+ p width))))
        (put-text-property beg (1- (point)) 'invisible t)))
    (insert "* Summary\n")
    (goto-char (point-min))
    (garbage-collect)
    (let ((k 0) (step 0) points elapsed (start (current-time)))
      (goto-char (point-min))
      (while (< k 48)
        (when (= step 2) (goto-char (point-min)) (setq step 0))
        (next-line 1)
        (push (point) points)
        (setq k (1+ k) step (1+ step)))
      (setq points (nreverse points) elapsed (float-time (time-subtract (current-time) start)))
      (unless (equal points (apply #'append (make-list 24 expected)))
        (error "Wrong positions %S" points))
      (princ (format "%.6f ms, 24 pairs of %d and %d\n"
                     (* elapsed 1000) (car points) (cadr points))))))
```

With the three binaries on your path, run each command once as shown,
then again with `PLAIN=1` before it to drop the faces.

```sh
romacs-vm-gui --loadup -Q --batch -l ./fold.el
emacs -Q --batch -l ./fold.el
neomacs -Q --batch -l ./fold.el
```

</details>

### The fold on screen

We put one 250,000-line fold between two headings in Fundamental mode
with wrapping on. We bound `m` to `next-line` (`C-n`) and Backspace to
`previous-line` (`C-p`). Both headless displays used a 96 × 26 grid in
Liberation Mono. Cells were 10 × 25 pixels in Romacs and 10 × 19 in both
other editors.

We timed native key dispatch to the first capture showing the cursor at
its destination, excluding physical display latency. We used a virtual
keyboard and screencopy on Wayland, XTest and XGetImage on X11. We
checked every command and position, the fold, faces and unchanged text.

After two calibration moves and two warmups, we alternated five moves
each way. The first highlighted Neomacs runs failed the calibration
check for the return move on both displays. We extended only that
untimed wait from 0.55 s to 1.55 s and reran those two sessions.

| Median ms, down / up | Romacs | GNU Emacs | Neomacs |
| --- | ---: | ---: | ---: |
| Wayland, highlighted | 7.82 / 11.86 | 112.83 / 182.41 | 16.47 / 541.04 |
| Wayland, plain | 7.49 / 11.88 | 22.87 / 60.02 | 7.82 / 11.89 |
| X11 via Xwayland, highlighted | 1.72 / 1.51 | 104.56 / 179.74 | 5.03 / 506.36 |
| X11 via Xwayland, plain | 1.69 / 1.58 | 18.09 / 52.72 | 1.73 / 1.51 |

### Eglot and Imenu

We minified the Shiki bundle from `hermes-desktop 2026.9.7-7` with
esbuild 0.28.1 (`--minify --format=esm`). The result has 19,108,949 ASCII
characters and SHA-256
`efde3f827fb12cde990ee2f00f62ad085caa8a5ba81cc415da8e601d6d67adf7`.
Acorn 8.17.0 supplied the last class, its three members and
the last six variable declarators. We passed that sample to
[`eglot--imenu-DocumentSymbol`](../lisp/progmodes/eglot.el) once and checked
the tree, names, kinds, regions and destinations. The clock starts with
the reply in memory. Server work and full-file indexing are excluded.

Timed separately, converting just those ten UTF-16 ranges with
`eglot-range-region` took **142 µs** in Romacs, 2.63 s in GNU
(**18,557×**) and 4.51 s in Neomacs (**31,823×**). ASCII lets Eglot add
a column offset directly. On the original bundle’s 10,007,192-character final line, which also contains
non-ASCII text, eight identifier ranges took **128 ms**, 4.20 s and 8.51 s
respectively. We checked both ends and the source text.

### Buttons and overlays

Put a URL button at either end of a generated build log. Give each of
100,000 lines a separate 24-character overlay with a direct `face`.
Alternate `forward-button` and `backward-button` 64 times from known line
starts near each end. Check both labels, every destination and the overlay
count. With 10,000 overlays using `category` instead, we lost to both
editors in 64 jumps. Romacs took 514 ms, GNU 242 ms and Neomacs 374 ms.

[Romacs tracks which properties overlays can supply](../crates/romacs-vm/src/annotation_primitives/overlay_mask.rs).
To isolate that lookup, start a bold overlay every 11 characters, each
spanning up to 175 characters. With 10,000 overlapping overlays, ask
`(next-single-char-property-change 1 'invisible)` 256 times. The answer
is always 110,001, the end of the buffer. Median totals over three passes
were **109 µs** in Romacs, 2.18 s in GNU (**20,088×**) and 3.23 s in
Neomacs (**29,738×**).

### Org notes

Write 180,000 paragraphs separated by blank lines, with a summary at the
top and no headings. Mark entries 63%, 84% and 72% of the way through.
Warm `org-element-at-point` once at the first marker. At each marker,
append a note to the summary and query the paragraph at the adjusted
position. Check the summary, type, bounds, content bounds and blank lines.

Skipping the warm query gave 5.03 ms in Romacs, 8.20 s in GNU and 7.82 s
in Neomacs. Adding a heading every 500 entries to the warm case narrowed
the gap to 1.14 ms, 13.09 ms and 26.24 ms respectively.

### Reviewing Agenda changes in ORG-NEWS

We used one copy of GNU Emacs 31.1’s `etc/ORG-NEWS` (9,688 lines, 366,821
bytes) with its original headings. For each of three entries in Org 8.0.1,
7.9.2 and 7.8.11, we inserted a comment above the first version heading,
jumped to a marker in the entry and called `org-up-heading-safe` to reach
its Agenda heading. The three comments added 108 characters.

Each cell is one timed pass over all three entries in a fresh batch
process on CPU 6, with undo enabled. We set up Org and the markers before
timing. For the last two rows we also visited all three parents beforehand.
The last row skips the comments and the jumps to the top.

| Three visits | Romacs `a2bcccb6d1b8` | GNU Emacs 31.1 | Neomacs 0.0.22 |
| --- | ---: | ---: | ---: |
| With edits, first visits | 2.22 ms | 3.16 ms | 3.43 ms |
| With edits, repeat visits | 2.21 ms | 3.22 ms | 4.33 ms |
| Without edits, repeat visits | 186 µs | 33 µs | 98 µs |

Romacs finished first with edits and last without them. All three editors
agreed on positions, heading levels and final text hashes. These short
runs measure Lisp calls only, excluding input and redisplay.

#### Navigating Org headings without edits

For this separate test we ran three passes per editor on CPU 6 in fresh
batch processes, with undo disabled. Load the same unmodified file as UTF-8
(366,773 characters) and enable Org mode. Before timing,
compute `step` with `(/ (point-max) 210)`. For each `i` from 0 through 199,
go to character position `1000 + i × step` and save `(line-beginning-position)`.

Jump to each of the 200 saved line beginnings with `goto-char`, call
`(org-up-heading-safe)` and record point. Jump back to the same start,
call `(org-end-of-subtree t t)` and record point again. The clock includes
both jumps and collecting the results in order. All nine passes returned
the same 400 positions. By median elapsed time, GNU Emacs took 2.35× as
long as Romacs and Neomacs took 4.01×.

| Elapsed ms | Romacs | GNU Emacs | Neomacs |
| --- | ---: | ---: | ---: |
| Pass 1 | 10.353776 | 23.676622 | 40.372156 |
| Pass 2 | 10.154582 | 24.071311 | 42.549770 |
| Pass 3 | 10.217216 | 23.961088 | 40.950939 |
| Median | 10.217216 | 23.961088 | 40.950939 |

### JSON Lines

Repeat cycles of 512 HTTP events to just under 16 MiB per ASCII record.
Bookmark 16 errors near the end of each of four records (67,072,328 bytes
total). Call `goto-char`, `point` and `current-column` at each bookmark.
Check every position, column and record hash. The offsets are known
before timing. This run used CPU 0 under concurrent load (one-minute
load average 6.50–6.74 at launch).

[Printable ASCII takes one column per byte](../crates/romacs-vm/src/text/read.rs).
On four shorter rows of about 2 MiB each, putting a tab just after each
opening brace took Romacs from 116 µs to 90.5 ms for the same 64 reads.

### Opening a directory in Dired

We loaded Dired, then timed `dired-noselect` and a line count once per
editor and size in batch. This includes GNU `ls` and building the buffer.
The directories held distinct two-byte files on read-only tmpfs with
cached metadata. The listings matched byte for byte.

| Files | Romacs | GNU Emacs | Neomacs |
| ---: | ---: | ---: | ---: |
| 5,000 | 65.17 ms | 88.31 ms | 91.61 ms |
| 500,000 | 5.23 s | 8.88 s | 9.26 s |

### Typing on a wrapped line

With the same capture methods, a 96 × 26 grid and blinking off, alternate
`m` and Backspace at the end of a wrapped ASCII line in Fundamental mode.
Check each edit, point and final text. Each median pools 64 individual
keys from each of three sessions. Compare within each row since sampling
and refresh differ.

| Initial line | Romacs | GNU Emacs | Neomacs |
| --- | ---: | ---: | ---: |
| X11, 64 bytes | 1.50 ms | 1.39 ms | 1.51 ms |
| X11, 32 KiB | **1.50 ms** | 14.25 ms | 3.14 ms |
| X11, 2 MiB | 1.52 ms | 2.66 ms | 3.15 ms |
| Wayland, 64 bytes | 9.37 ms | 9.71 ms | 9.96 ms |
| Wayland, 32 KiB | **9.93 ms** | 19.96 ms | 11.81 ms |
| Wayland, 2 MiB | 9.85 ms | 11.01 ms | 11.08 ms |

---

## Remote editing vs. GNU TRAMP

Romacs uses `romacs-remote` over Tailscale, SSH, or containers, with a
Python 3 fallback. We measured against GNU TRAMP on a 1 ms LAN connection
over Tailscale and a 121 ms WAN connection over SSH.

| | Romacs | GNU TRAMP | |
| --- | ---: | ---: | ---: |
| Cold connect (LAN direct Tailscale) | **5.2 ms** | 1.11 s | **213×** |
| Cold connect (121 ms WAN, SSH) | **497 ms** | 6.44 s | **13×** |
| List `/etc` with attrs, LAN (uncached / cached) | **1.3 ms** / **170 µs** | 167 ms | **126×** / **982×** |
| Open 562 KB file, LAN (uncached / cached) | **13.2 ms** / **379 µs** | 318 ms | **24×** / **839×** |
| Open file or list `/etc`, 121 ms WAN (1 RTT / cached) | **122 ms** / **62 µs** | 1.28 s | **10×** / **20,600×** |
| 20× `file-attributes` (LAN / 121 ms WAN) | **140 µs** / **190 µs** | 33 ms / 151 ms | **235×** / **795×** |

## Browser tasks

<!-- agentbench-chatgpt-begin -->
### ChatGPT desktop

With the same model on both sides (GPT-6.2 Sol, high reasoning), an agent
using Romacs's browser finishes everyday web tasks such as shopping,
comparing prices and looking up opening hours, flights and trains about
**15% faster** than the ChatGPT desktop app's built-in browser, and reads
about half as much page text to do it.

| | ChatGPT desktop | Romacs |
| --- | ---: | ---: |
| Everyday tasks solved | 7/7 | 7/7 |
| Total time | 176 s | **147 s** |
| Time spent in browser tools | 70 s | **41 s** |
<!-- agentbench-chatgpt-end -->

### Playwright MCP and Chrome DevTools MCP

<!-- agentbench-wins-begin -->
Against the common browser tools for agents (Claude Opus 5.5), Romacs
solves the same tasks with about **30% fewer tool calls** and slightly
faster, while offering half as many tools.

Romacs uses libcef to render pages off-screen, so an agent can browse
without opening a visible window.

| | Romacs | Playwright MCP | Chrome DevTools MCP |
| --- | ---: | ---: | ---: |
| Tasks solved | 45/45 | 45/45 | 45/45 |
| Total time | **204 s** | 229 s | 231 s |
| Tool calls | **77** | 108 | 114 |
<!-- agentbench-wins-end -->

See the [browser benchmark harness](../crates/romacs-vm-gui/harness/README.md#browser-tools-for-agents-agentbench)
for the method, per-task results and losses.

---

## GNU Emacs highlights

<!-- perfbench-lead-begin -->
These timings come from the [December 6 run against pinned GNU Emacs](#earlier-run-against-pinned-gnu-emacs).

| Task | Romacs | GNU Emacs | Speedup |
| --- | ---: | ---: | ---: |
| Syntax parse a 40K-line C file (10 edits) | **594 µs** | 108 ms | **181×** |
| Open a 15 MB C header, UI freeze | **12.8 ms** | 1.84 s | **144×** |
| Fuzzy file-find across 5,000 files (`C-x C-f`) | **2.51 ms** | 88.2 ms | **35×** |
| Type a key in a 40K-line C file | **1.04 ms** | 15.4 ms | **15×** |
| Fontify a 40K-line C file | **303 ms** | 831 ms | **2.7×** |
| Open a 15 MB C header | **12.9 ms** | 1.9 s | **147×** |
| Open a 40K-line C file | **23 ms** | 423 ms | **18×** |
<!-- perfbench-lead-end -->

## Earlier run against pinned GNU Emacs

Romacs release build `f97cd95b4503` (2026-12-06, compiled Lisp store) against
pinned, natively compiled GNU Emacs `32.0.50` (`45b0f769`, `.elc` and native
compilation) and `notmuch 0.40`.  Both engines use the same pinned
`tree-sitter-c` grammar (`3aa2995549d5`, ABI 14), private `HOME`/`XDG`/`TMPDIR`
directories, and pinned inputs.  Every figure is the median of 3 runs on a
quiet host (`load 0.3 -> 1.9`), with user-space instructions counted via
`perf stat -e instructions:u`; losses are included.

```sh
python3 -B crates/romacs-vm-gui/harness/perfbench/perfbench.py --romacs BINARY --romacs-profile release
python3 -B crates/romacs-vm-gui/harness/perfbench/perfbench.py --romacs BINARY --romacs-profile release --only mail
python3 -B crates/romacs-vm-gui/harness/perfbench/perfbench.py --romacs BINARY --romacs-profile release --only elb
python3 -B crates/romacs-vm-gui/harness/perfbench/perfbench.py --romacs BINARY --romacs-profile release --only headline
```

## AMD Ryzen 9 5950X (x86_64 Linux)

### Interactive Responsiveness & Session Operations (GUI)

Measured under headless `labwc` (1280×900).  "UI freeze" is the longest gap
between ticks of a 5 ms main-loop timer. Across the UI freeze rows below,
the largest gap in Romacs was **12.8 ms**. A 60 Hz frame lasts 16.7 ms.

| Workload | Romacs | GNU Emacs | Speedup (wall) | Instr (R/G) |
| --- | ---: | ---: | ---: | ---: |
| Type during `keep-lines` on 6.5 MB — UI freeze | **5.71 ms** | 3.80 s | **664×** | — |
| Type during `keep-lines` on 6.5 MB — total wall | **144 ms** | 3.75 s | **26×** | `0.04×` |
| Open 15 MB C header (`c-ts-mode`) — total wall | **12.9 ms** | 1.90 s | **147×** | `0.14×` |
| Open 15 MB C header (`c-ts-mode`) — UI freeze | **12.8 ms** | 1.84 s | **144×** | — |
| Fuzzy file-find 5,000 files (`romacs-complete` vs GNU `fido`) | **2.51 ms** | 88.2 ms | **35×** | `0.03×` |
| Open `xdisp.c` (40K lines, `c-ts-mode`) — UI freeze | **12.2 ms** | 401 ms | **33×** | — |
| Open `xdisp.c` (40K lines, `c-ts-mode`) — total wall | **23.0 ms** | 423 ms | **18×** | `0.48×` |
| Type a key in `xdisp.c` (`c-ts-mode`, GUI) | **1.04 ms** | 15.4 ms | **15×** | `0.29×` |
| `vc-print-root-log` (entire GNU Emacs history) — UI freeze | **8.79 ms** | 54.0 ms | **6.1×** | — |
| `vc-print-root-log` (entire GNU Emacs history) — total wall | **2.68 s** | 14.3 s | **5.3×** | `0.21×` |
| Jump `M->` and `M-<` in `xdisp.c` (`c-ts-mode`) | **1.02 ms** | 5.02 ms | **4.9×** | `0.10×` |
| Jump `goto-line` forward / back in `xdisp.c` (`c-ts-mode`) | **1.52 / 1.43 ms** | 6.34 / 5.50 ms | **4.2× / 3.8×** | `0.17× / 0.12×` |
| `M-x` (`fido-vertical` in both, per key) | **4.32 ms** | 15.6 ms | **3.6×** | `0.45×` |
| `C-x C-f` 5,000 files (`fido-vertical` in both, per key) | **34.5 ms** | 88.2 ms | **2.6×** | `0.35×` |
| Switch theme, first visit (wall / UI freeze) | **11.4 / 11.4 ms** | 26.6 / 25.5 ms | **2.3× / 2.2×** | `4.31×` |
| Switch theme, cycled (wall / UI freeze) | **3.27 / 3.21 ms** | 6.26 / 5.68 ms | **1.9× / 1.8×** | — |
| Scroll `C-v` in `subr.el` (`emacs-lisp-mode`) | **1.26 ms** | 2.28 ms | **1.8×** | `0.52×` |
| Scroll `C-v` in `xdisp.c` (`c-ts-mode`) | **1.19 ms** | 1.95 ms | **1.6×** | `0.68×` |
| Key `self-insert` in plain text | **751 µs** | 1.07 ms | **1.4×** | `0.20×` |
| Launch GUI to idle (`launch to first paint`: **281 ms**) | **311 ms** | 434 ms | **1.4×** | — |
| Key `C-n` in plain text¹ | 603 µs | **278 µs** | 0.46× | `0.23×` |
| Key `self-insert` in `subr.el` (`emacs-lisp-mode`)¹ | 1.16 ms | **496 µs** | 0.43× | `0.23×` |
| Key `C-f` in plain text¹ | 523 µs | **80.7 µs** | 0.15× | `0.17×` |

¹ Romacs executes **4–6× fewer CPU instructions** (`0.17×–0.23×`) on these
sub-millisecond keys; the ~0.5 ms wall floor comes from headless Wayland/llvmpipe
frame submission rather than CPU work.

### Large-File I/O & Bulk Operations (Batch)

| Workload | Romacs | GNU Emacs | Speedup (wall) | Instr (R/G) |
| --- | ---: | ---: | ---: | ---: |
| `undo flush-lines` 23.4 MB (20K Occur markers) | **329 ms** | 9.59 s | **29×** | `0.31×` |
| `undo keep-lines` 23.4 MB (20K Occur markers) | **409 ms** | 10.86 s | **27×** | `0.34×` |
| `keep-lines` 23.4 MB plain | **423 ms** | 5.22 s | **12×** | `0.07×` |
| First `M->` / first key at end of 8.13 MB Elisp | **60.9 / 60.5 ms** | 237 / 242 ms | **3.9× / 4.0×** | `0.23×` |
| `flush-lines` 23.4 MB (20K Occur markers) | **6.05 s** | 18.9 s | **3.1×** | `1.84×` |
| `keep-lines` 23.4 MB (20K Occur markers) | **9.03 s** | 26.5 s | **2.9×** | `0.65×` |
| Visit, edit, save 100 MB (peak RSS: 215 vs 153 MiB) | **118 ms** | 202 ms | **1.7×** | `0.20×` |
| Visit, edit, save 1 GB (peak RSS: 1.17 vs 0.99 GiB) | **1.37 s** | 1.90 s | **1.4×** | `0.17×` |
| `flush-lines` 23.4 MB plain | 323 ms | **137 ms** | 0.43× | `1.96×` |
| `undo keep-lines` 23.4 MB plain (no markers) | 387 ms | **48.4 ms** | 0.13× | `8.21×` |
| `undo flush-lines` 23.4 MB plain (no markers) | 312 ms | **34.1 ms** | 0.11× | `7.99×` |

### Syntax, Font-Lock, Search & Everyday Batch Commands

| Workload | Romacs | GNU Emacs | Speedup (wall) | Instr (R/G) |
| --- | ---: | ---: | ---: | ---: |
| `syntax-ppss` `xdisp.c` (`c-ts-mode`, 10 edits) | **594 µs** | 108 ms | **181×** | `0.004×` |
| `syntax-ppss` `fileio.c` (`c-ts-mode`, 10 edits) | **354 µs** | 19.0 ms | **54×** | `0.01×` |
| Uncompiled Lisp (`dolist 10` / named call / arithmetic)² | **85.4 / 7.7 / 7.8 ns** | 2.71 µs / 225 / 146 ns | **32× / 29× / 19×** | `0.03–0.04×` |
| `font-lock-ensure` `fileio.c` (vs GNU CC Mode reference) | **56.8 ms** | 858 ms | **15×** | `0.07×` |
| `syntax-ppss` `subr.el` (`emacs-lisp-mode`, 10 edits) | **11.0 ms** | 97.2 ms | **8.8×** | `0.09×` |
| `key in the middle` `fileio.c` (`c-ts-mode`, 20 keys) | **124 ms** | 410 ms | **3.3×** | `0.26×` |
| `key in the middle` `xdisp.c` (`c-ts-mode`, 20 keys) | **91.5 ms** | 270 ms | **3.0×** | `0.29×` |
| `font-lock-ensure` `fileio.c` (`c-ts-mode`) | **56.0 ms** | 162 ms | **2.9×** | `0.31×` |
| `font-lock-ensure` `xdisp.c` (`c-ts-mode`) | **303 ms** | 831 ms | **2.7×** | `0.33×` |
| `scan-lists` `xdisp.c` (`c-ts-mode`, 500×) | **43.3 ms** | 102 ms | **2.4×** | `0.44×` |
| `dired` 5,000 files | **64.5 ms** | 106 ms | **1.6×** | `0.46×` |
| `font-lock-ensure` `subr.el` (`emacs-lisp-mode`) | **86.6 ms** | 122 ms | **1.4×** | `0.54×` |
| `forward-comment` `subr.el` (`emacs-lisp-mode`, 1000×) | **20.5 ms** | 28.7 ms | **1.4×** | `0.67×` |
| `scan-lists` `subr.el` (`emacs-lisp-mode`, 500×) | **5.00 ms** | 6.74 ms | **1.3×** | `0.53×` |
| `occur` over `xdisp.c` | **15.3 ms** | 18.9 ms | **1.2×** | `0.57×` |
| `project-find-regexp` over repository | **331 ms** | 395 ms | **1.2×** | `0.76×` |
| `describe-function` `find-file` | **41.7 ms** | 45.7 ms | **1.1×** | `0.78×` |
| `shell-command-to-string` (20 runs) | 27.0 ms | **24.8 ms** | 0.92× | `1.09×` |
| `font-lock-ensure` `ORG-NEWS` | 155 ms | **114 ms** | 0.73× | `1.01×` |
| `startup -Q --batch` (process to exit) | 90.6 ms | **62.1 ms** | 0.69× | `0.87×` |
| `forward-comment` `fileio.c` (`c-ts-mode`, 1000×) | 22.9 ms | **13.8 ms** | 0.60× | `1.60×` |
| `forward-comment` `xdisp.c` (`c-ts-mode`, 1000×) | 36.1 ms | **15.6 ms** | 0.43× | `2.09×` |

² GNU interprets uncompiled `.el` files; Romacs compiles them on load into its
compiled store.

### Mail (`romacs-mail` vs `notmuch 0.40` & GNU `smtpmail`)

Synthetic deterministic 5,000-message / 1,000-thread RFC 5322 Maildir (exact
count, ordered `(subject, total)`, per-`Message-ID` body, and tag-mutation
parity verified across both engines).  SMTP send measures UI-thread block time
against a deterministic local loopback `127.0.0.1` server with a 50 ms delay.

| Workload | Romacs (`romacs-mail`) | Reference (`notmuch` / `smtpmail`) | Speedup (wall) | Instr (R/Ref) |
| --- | ---: | ---: | ---: | ---: |
| SMTP send UI block (async spool vs blocking `smtpmail`) | **1.16 ms** | 134 ms | **116×** | `0.01×` |
| Cold index 5,000 msgs (DB: **4.24 MiB** vs 12.27 MiB) | **175 ms** | 1.43 s | **8.1×** | `0.11×` |
| `count tag:inbox` | **10.2 ms** | 37.5 ms | **3.7×** | `0.003×` |
| `tag -inbox +archived` (1 thread) | **9.30 ms** | 34.4 ms | **3.7×** | `0.06×` |
| `search tag:inbox` (top 50 threads) | **10.7 ms** | 15.7 ms | **1.5×** | `0.08×` |
| `search` common FTS token (~20% corpus) | **11.4 ms** | 16.2 ms | **1.4×** | `0.07×` |
| `show` 5-message thread (full bodies) | **9.52 ms** | 12.9 ms | **1.4×** | `0.06×` |
| Incremental index (+100 new messages) | **50.0 ms** | 66.4 ms | **1.3×** | `0.43×` |
| `search` rare FTS token (3 threads) | **10.5 ms** | 12.2 ms | **1.2×** | `0.15×` |

*(The CLI `romacs-mail` commands above include process spawn; in live UI use,
`romacs-mail.el` speaks over a persistent Unix socket + read-only SQLite WAL
with sub-millisecond query latency.)*

### Pure-Lisp Compute: GNU ELPA `elisp-benchmarks 1.16`

Romacs's bytecode VM (compiled store, no JIT yet) against GNU `.elc` bytecode
and GNU native compilation (`libgccjit`).  20 of 22 members ran on both
engines (`elb-bytecomp` skipped for missing `read-positioning-symbols`;
`elb-scroll` skipped for missing `elb-scroll-entry`).  We report the median ratio because
very short native runs such as `fibn` and `fibn-rec` skew the mean.

| Member | Romacs | GNU `.elc` | GNU native | R / `.elc` wall (instr) | R / native wall |
| --- | ---: | ---: | ---: | ---: | ---: |
| **Geometric mean (20 members)** | 1.96 s | **1.81 s** | — | 1.08× (**0.92×** instr) | — |
| **Median ratio (20 members)** | — | — | — | 1.05× (**0.80×** instr) | 2.88× |
| `fibn-named-let` | **1.07 s** | 1.79 s | 856 ms | **0.60×** (`0.46×`) | 1.25× |
| `fibn` | **861 ms** | 1.42 s | 11.4 µs | **0.61×** (`0.41×`) | 75,231× |
| `bubble-no-cons` | **4.07 s** | 5.83 s | 593 ms | **0.70×** (`0.57×`) | 6.86× |
| `fibn-rec` | **1.44 s** | 1.91 s | 11.4 µs | **0.75×** (`0.69×`) | 125,397× |
| `fibn-tc` | **1.25 s** | 1.64 s | 2.49 ms | **0.77×** (`0.64×`) | 504× |
| `inclist-type-hints` | **5.80 s** | 7.50 s | 418 ms | **0.77×** (`0.69×`) | 13.9× |
| `inclist` | **5.74 s** | 7.19 s | 616 ms | **0.80×** (`0.69×`) | 9.33× |
| `flet` | **3.59 s** | 4.02 s | 969 ms | **0.89×** (`0.70×`) | 3.71× |
| `bubble` | **2.15 s** | 2.33 s | 660 ms | **0.92×** (`0.86×`) | 3.26× |
| `listlen-tc` | 1.60 s | **1.57 s** | 83.3 ms | 1.02× (`0.75×`) | 19.2× |
| `pcase` | 4.15 s | **3.84 s** | 1.66 s | 1.08× (`1.11×`) | 2.51× |
| `nbody` | 2.44 s | **2.14 s** | 1.24 s | 1.14× (`1.40×`) | 1.97× |
| `font-lock` | 487 ms | **414 ms** | 409 ms | 1.18× (`0.93×`) | 1.19× |
| `eieio` | 904 ms | **761 ms** | 749 ms | 1.19× (`1.19×`) | 1.21× |
| `map-closure` | 3.98 s | **3.31 s** | 3.01 s | 1.20× (`0.73×`) | 1.32× |
| `smie` | 1.26 s | **896 ms** | 885 ms | 1.41× (`1.03×`) | 1.43× |
| `pack-unpack` | 326 ms | **210 ms** | 208 ms | 1.55× (`1.49×`) | 1.57× |
| `dhrystone` | 3.61 s | **2.20 s** | 1.51 s | 1.64× (`1.25×`) | 2.40× |
| `pidigits` | 7.52 s | **3.11 s** | 3.05 s | 2.42× (`3.40×`) | 2.46× |
| `pack-unpack-old` | 1.21 s | **367 ms** | 370 ms | 3.31× (`2.28×`) | 3.28× |

---

## ThinkPad X220 (Intel Core i5-2520M, 2011)

Same release build `f97cd95b4503` and pinned GNU Emacs `32.0.50` (`45b0f769`,
native-comp) on a 15-year-old 2-core / 4-thread laptop (15 GiB RAM, encrypted
btrfs).  Even on 2011 mobile hardware, `keep-lines` UI freeze drops from
**11.6 s to 10.3 ms (1,120×)** — still under one 60 Hz frame.

### Interactive Responsiveness & Session Operations (GUI)

| Workload | Romacs | GNU Emacs | Speedup (wall) | Instr (R/G) |
| --- | ---: | ---: | ---: | ---: |
| Type during `keep-lines` on 6.5 MB — UI freeze | **10.3 ms** | 11.6 s | **1,120×** | — |
| Type during `keep-lines` on 6.5 MB — total wall | **817 ms** | 11.4 s | **14×** | `0.05×` |
| Open 15 MB C header (`c-ts-mode`) — total wall | **40.0 ms** | 5.47 s | **137×** | `0.14×` |
| Open 15 MB C header (`c-ts-mode`) — UI freeze | **39.5 ms** | 5.35 s | **136×** | — |
| Open `xdisp.c` (40K lines, `c-ts-mode`) — UI freeze | **34.1 ms** | 1.02 s | **30×** | — |
| Fuzzy file-find 5,000 files (`romacs-complete` vs GNU `fido`) | **7.57 ms** | 210 ms | **28×** | `0.01×` |
| Type a key in `xdisp.c` (`c-ts-mode`, GUI) | **2.43 ms** | 46.4 ms | **19×** | `0.27×` |
| Open `xdisp.c` (40K lines, `c-ts-mode`) — total wall | **60.7 ms** | 1.07 s | **18×** | `0.31×` |
| Jump `goto-line` back / forward in `xdisp.c` (`c-ts-mode`) | **4.28 / 4.95 ms** | 39.6 / 16.2 ms | **9.2× / 3.3×** | `0.03× / 0.09×` |
| Jump `M->` and `M-<` in `xdisp.c` (`c-ts-mode`) | **2.38 ms** | 14.3 ms | **6.0×** | — |
| Key `self-insert` in plain text | **1.95 ms** | 7.09 ms | **3.6×** | `0.06×` |
| `vc-print-root-log` (entire GNU Emacs history) — wall / UI freeze | **8.62 s / 36.1 ms** | 30.3 s / 121 ms | **3.5× / 3.4×** | `0.20×` |
| Scroll `C-v` in `subr.el` / `xdisp.c` | **3.79 / 4.47 ms** | 11.2 / 12.6 ms | **3.0× / 2.8×** | `0.39× / 0.56×` |
| `M-x` (`fido-vertical` in both, per key) | **15.6 ms** | 40.0 ms | **2.6×** | `0.35×` |
| `C-x C-f` 5,000 files (`fido-vertical` in both, per key) | **102 ms** | 210 ms | **2.1×** | `0.34×` |
| Launch GUI to idle (`launch to first paint`: **532 ms**) | **597 ms** | 869 ms | **1.5×** | `0.75×` |
| Switch theme, first visit (wall / UI freeze) | **40.2 / 39.7 ms** | 54.4 / 51.0 ms | **1.4× / 1.3×** | `10.5×` |
| Key `C-n` in plain text | 1.43 ms | **1.17 ms** | 0.82× | `0.01×` |
| Switch theme, cycled (wall / UI freeze) | 10.5 / 10.2 ms | **7.54 / 5.76 ms** | 0.72× / 0.57× | — |
| Key `self-insert` in `subr.el` (`emacs-lisp-mode`) | 3.18 ms | **1.76 ms** | 0.55× | `0.01×` |
| Key `C-f` in plain text | 1.26 ms | **287 µs** | 0.23× | — |

### Large-File I/O, Bulk & Batch Operations

| Workload | Romacs | GNU Emacs | Speedup (wall) | Instr (R/G) |
| --- | ---: | ---: | ---: | ---: |
| `syntax-ppss` `xdisp.c` (`c-ts-mode`, 10 edits) | **1.48 ms** | 257 ms | **173×** | `0.004×` |
| `undo keep-lines` 23.4 MB (20K Occur markers) | **946 ms** | timeout (>45 s) | **>47×** | — |
| `syntax-ppss` `fileio.c` (`c-ts-mode`, 10 edits) | **1.00 ms** | 46.3 ms | **46×** | `0.01×` |
| `undo flush-lines` 23.4 MB (20K Occur markers) | **753 ms** | 12.6 s | **17×** | `0.31×` |
| `keep-lines` 23.4 MB plain | **1.14 s** | 13.4 s | **12×** | `0.07×` |
| `syntax-ppss` `subr.el` (`emacs-lisp-mode`, 10 edits) | **30.1 ms** | 227 ms | **7.5×** | `0.09×` |
| First `M->` / first key at end of 8.13 MB Elisp | **152 / 153 ms** | 542 / 562 ms | **3.6× / 3.7×** | `0.23×` |
| `font-lock-ensure` `xdisp.c` (`c-ts-mode`) | **755 ms** | 2.01 s | **2.7×** | `0.33×` |
| `keep-lines` / `flush-lines` 23.4 MB (20K Occur markers) | **19.3 / 13.1 s** | 42.0 / 27.0 s | **2.2× / 2.1×** | `0.65× / 1.84×` |
| Visit, edit, save 100 MB (peak RSS: 235 vs 154 MiB) | **483 ms** | 686 ms | **1.4×** | `0.24×` |
| Visit, edit, save 1 GB³ (peak RSS: 1.30 vs 0.99 GiB, 0 swap-out) | **4.65 s** | 6.44 s | **1.4×** | `0.18×` |
| `dired` 5,000 files | **144 ms** | 199 ms | **1.4×** | `0.46×` |
| `occur` `xdisp.c` / `project-find-regexp` repo | **39.3 / 741 ms** | 46.7 / 804 ms | **1.2× / 1.1×** | `0.59× / 0.79×` |
| `startup -Q --batch` (process to exit) | 171 ms | **114 ms** | 0.67× | `0.95×` |
| `font-lock-ensure` `ORG-NEWS` | 445 ms | **256 ms** | 0.58× | `1.02×` |
| `flush-lines` 23.4 MB plain | 862 ms | **320 ms** | 0.37× | `1.96×` |
| `undo keep-lines` / `flush-lines` 23.4 MB plain (no markers) | 896 / 727 ms | **92.6 / 71.9 ms** | 0.10× / 0.10× | `8.20× / 7.97×` |

³ Raw 3-run median (its own 6 × 1 GB encrypted-btrfs writeback pushed 1-min loadavg to 4.1 over the harness's 4.0 quiet-host threshold).

### Mail & `elisp-benchmarks 1.16` (X220)

| Workload | Romacs | Reference | Speedup (wall) | Instr (R/Ref) |
| --- | ---: | ---: | ---: | ---: |
| Mail SMTP send UI block (vs blocking `smtpmail`) | **2.12 ms** | 185 ms | **87×** | `0.01×` |
| Mail cold index 5,000 msgs (DB: **4.24** vs 12.27 MiB) | **295 ms** | 2.96 s | **10×** | `0.10×` |
| Mail `count` / `tag` / `search` / `show` (vs `notmuch 0.40`) | **17.4–22.7 ms** | 26.3–82.3 ms | **1.5–4.2×** | `0.003–0.15×` |
| Mail incremental index (+100 messages) | **66.1 ms** | 110 ms | **1.7×** | `0.39×` |
| `elisp-benchmarks` (20 members, median vs GNU `.elc` / native) | — | — | **1.01×** / 0.32× | **`0.80×`** (`.elc`) |
| `elisp-benchmarks` (20 members, geomean vs GNU `.elc`) | 4.21 s | **3.76 s** | 0.89× | **`0.92×`** |
