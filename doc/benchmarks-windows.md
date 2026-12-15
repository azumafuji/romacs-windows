# Benchmarks on Windows

Romacs release build `0fcceb7e7` (`windows/gui-bringup`, 2026-12-15) against
the official GNU Emacs 31.1 for Windows (`emacs-31.1.zip`, built with MinGW,
its own Lisp compiled natively ahead of time, checked against GNU's signature)
and Neomacs 0.0.22 (`neomacs-0.0.22-x86_64-pc-windows-msvc.zip`, checked
against its `SHA256SUMS`).  The inputs are upstream's pinned ones: GNU's tree
at `c9d5ef0f`, whose `xdisp.c`, `fileio.c`, `subr.el` and `ORG-NEWS` are
byte-identical to those of upstream's pin `45b0f769`, and the same 23.4 MB
corpus (SHA-256 `8ff3d02e…`).  GNU and Neomacs parse C with the grammar Romacs
links (`tree-sitter-c` `3aa29955`, ABI 14), built with MSVC.  Each engine runs
in a private `HOME` with a plain Windows environment, and every figure is the
median of 3 runs, the engines taking turns.

```powershell
python crates/romacs-vm-gui/harness/perfbench/perfbench_windows.py fixtures --out DIR --elb TAR
python crates/romacs-vm-gui/harness/perfbench/perfbench_windows.py run --fixtures DIR --out OUT --romacs EXE --gnu EXE --neomacs EXE --grammars DIR
python crates/romacs-vm-gui/harness/perfbench/perfbench_windows.py table OUT/TIME/results.json
```

How this differs from upstream's Linux figures ([benchmarks.md](benchmarks.md)):

- **Wall time only.**  Windows has no `perf`, so there are no instruction
  counts, and no load average to set noisy runs aside.  The machine is the
  owner's laptop with its desktop applications open: treat differences under
  about 10% as noise.
- **Romacs loads its Lisp from source.**  The port has no compiled-Lisp store
  and no world image yet, so every start reads GNU's Lisp from source and a
  workload's own Lisp is not compiled ahead of use.  Upstream's Romacs runs
  from both.  A load from source reads, expands and compiles the file there
  and then, so this costs load time, not run time: it shows in the starts
  and in a library's first use.  Romacs's first `open xdisp.c` of the three,
  which loads `c-ts-mode`, took 281 ms, and the next two 48 and 28 ms.
- **GUI keys come from inside the editor.**  There is no headless compositor
  to type into a window, so each editor reads its keys from
  `unread-command-events`, fed by a timer (`perfbench-windows.el`).  A key's
  latency is still measured from `pre-command-hook` to the next idle moment,
  and a command's UI freeze is still the longest gap between the ticks of a
  5 ms timer, both by upstream's own Lisp.  The windows are 1280×860 pixels,
  in Consolas 14.
- **GNU cannot compile natively at run time.**  The Windows build ships its
  own Lisp natively compiled but no `libgccjit`, so the elisp-benchmarks
  suite has no GNU native column.

### What each engine loads and is configured with

As upstream does, no engine reads a user's configuration, and no engine has a
row's Lisp loaded for it.  At the start of a batch row's Lisp (`-Q --batch`):

| | Romacs | GNU Emacs | Neomacs |
| --- | ---: | ---: | ---: |
| Features loaded | 180 | 125 | 121 |
| A row's mode loaded already (`c-ts-mode`, `cc-mode`, `org`, `dired`, `icomplete`) | no | no | no |
| Its own Lisp runs as | source | native code | bytecode |
| `gc-cons-threshold` | 128 MiB | 800 KB | 800 KB |

Each row loads its mode in the untimed setup, and the timed body starts after
it.  The 55 features Romacs has beyond GNU's are its own runtime's (`project`,
`cl-lib` and the like).  The GUI rows take upstream's two configurations
unchanged: for keys and completion, Romacs turns its own defaults off and runs
GNU's `fido-vertical-mode`, while GNU and Neomacs get the settings Romacs's
`--loadup` makes (no menu, tool or scroll bars, `scroll-conservatively` 101,
the same completion styles); for opening files and switching themes, each
engine runs as it ships.

`gc-cons-threshold` is the one setting that differs, and upstream leaves it
at each engine's default too.  The two do not mean quite the same thing:
Romacs's collector is generational, so its threshold paces only full
collections, while GNU's paces every collection.  [Same `gc-cons-threshold`
in every engine](#same-gc-cons-threshold-in-every-engine) below measures what
equalizing it changes.

## 12th Gen Intel Core i7-12700H laptop (Windows 11, 20 threads, 15.7 GB)

On AC power, the GPU an NVIDIA GeForce RTX 3060 Laptop GPU through
Vulkan.  A ratio is the other engine's time over Romacs's: above 1,
Romacs is faster.  TBD marks a row an engine cannot run yet, and why is in
the notes.

### Interactive responsiveness and session operations (GUI)

| Workload | Romacs | GNU Emacs | Neomacs | vs GNU Emacs | vs Neomacs |
| --- | ---: | ---: | ---: | ---: | ---: |
| open 15 MB header c-ts-mode | 37.1 ms (freeze 36.7 ms) | 898 ms (freeze 820 ms) | 963 ms (freeze 911 ms) | **24×** | **26×** |
| key self-insert xdisp.c c-ts-mode | 1.77 ms | 28.9 ms | 29.2 ms | **16×** | **16×** |
| jump M-> and M-< xdisp.c c-ts-mode | 1.65 ms | 19.7 ms | 3.18 ms | **12×** | **1.9×** |
| open xdisp.c c-ts-mode | 47.9 ms (freeze 47.8 ms) | 528 ms (freeze 278 ms) | 532 ms (freeze 292 ms) | **11×** | **11×** |
| jump goto-line forward xdisp.c c-ts-mode | 3.28 ms | 33 ms | 25.6 ms | **10×** | **7.8×** |
| jump goto-line back xdisp.c c-ts-mode | 3.11 ms | 26.4 ms | 22.1 ms | **8.5×** | **7.1×** |
| key self-insert text | 1.43 ms | 11.4 ms | 1.43 ms | **8.0×** | 1.00× |
| scroll C-v xdisp.c c-ts-mode | 2.48 ms | 19.3 ms | 4.07 ms | **7.8×** | **1.6×** |
| theme switch cycled | 13.9 ms (freeze 13.6 ms) | 91.8 ms (freeze 87.1 ms) | TBD | **6.6×** | — |
| scroll C-v subr.el emacs-lisp-mode | 4.22 ms | 18.8 ms | 5.34 ms | **4.5×** | **1.3×** |
| M-x fido | 9.11 ms | 33.5 ms | 34.6 ms | **3.7×** | **3.8×** |
| theme switch first visit | 48.5 ms (freeze 48.4 ms) | 97.4 ms (freeze 92.3 ms) | 80.7 ms (freeze 57.8 ms) | **2.0×** | **1.7×** |
| key C-n text | 1.35 ms | 2.51 ms | 2.44 ms | **1.9×** | **1.8×** |
| C-x C-f 5000 files fido | 169 ms | 282 ms | 284 ms | **1.7×** | **1.7×** |
| key C-f text | 915 µs | 1.38 ms | 967 µs | **1.5×** | **1.1×** |
| key self-insert subr.el emacs-lisp-mode | 2.23 ms | 2.67 ms | 2.46 ms | **1.2×** | **1.1×** |
| launch to idle | 2.04 s | 409 ms | 1.26 s | 0.20× | 0.62× |
| C-x C-f 5000 files romacs-complete | 4.09 ms | — | — | — | — |

- launch to idle: process start to the first idle moment, the init perfbench.py gives each engine; the first launch warms the file cache
- key self-insert text, key C-f text, key C-n text and 10 more: 20 keys a round, fed through unread-command-events; Romacs with its own defaults off, as on Linux
- open xdisp.c c-ts-mode, open 15 MB header c-ts-mode, theme switch first visit: each engine as it ships; F5 fed through unread-command-events; block is the longest gap between 5 ms ticks
- theme switch cycled: each engine as it ships; F5 fed through unread-command-events; block is the longest gap between 5 ms ticks; Neomacs: not run: loading the themes it cycles through failed ("Cannot open load file")

### Large-file I/O and bulk operations (batch)

| Workload | Romacs | GNU Emacs | Neomacs | vs GNU Emacs | vs Neomacs |
| --- | ---: | ---: | ---: | ---: | ---: |
| undo keep-lines 23.4 MB 20K occur markers | 96.8 ms | 9.99 s | 12.6 s | **103×** | **130×** |
| keep-lines 23.4 MB plain | 108 ms | 9.03 s | 9.52 s | **84×** | **88×** |
| keep-lines 23.4 MB 20K occur markers | 391 ms | 28 s | 35.9 s | **72×** | **92×** |
| flush-lines 23.4 MB 20K occur markers | 508 ms | 32.7 s | 45.1 s | **64×** | **89×** |
| undo flush-lines 23.4 MB 20K occur markers | 142 ms | 8.6 s | 12.6 s | **61×** | **89×** |
| first key at end of 8.13 MB Elisp | 67.3 ms | 545 ms | 101 ms | **8.1×** | **1.5×** |
| first M-> in 8.13 MB Elisp | 64.1 ms | 518 ms | 102 ms | **8.1×** | **1.6×** |
| flush-lines 23.4 MB plain | 125 ms | 377 ms | 316 ms | **3.0×** | **2.5×** |
| visit edit save 100 MB | 167 ms | 247 ms | 515 ms | **1.5×** | **3.1×** |
| visit edit save 1 GB | 1.72 s | 2.22 s | 5.31 s | **1.3×** | **3.1×** |
| undo keep-lines 23.4 MB plain | 74.3 ms | 78.7 ms | 58 ms | **1.1×** | 0.78× |
| undo flush-lines 23.4 MB plain | 111 ms | 90.6 ms | 153 ms | 0.82× | **1.4×** |

- keep-lines 23.4 MB plain, keep-lines 23.4 MB 20K occur markers: keep lines matching [a-z]
- flush-lines 23.4 MB plain, flush-lines 23.4 MB 20K occur markers: flush lines matching ^[ tab]*$
- undo keep-lines 23.4 MB plain, undo keep-lines 23.4 MB 20K occur markers: one undo after keep lines matching [a-z]
- undo flush-lines 23.4 MB plain, undo flush-lines 23.4 MB 20K occur markers: one undo after flush lines matching ^[ tab]*$
- first M-> in 8.13 MB Elisp: cold end-of-buffer and final-line fontification in batch
- first key at end of 8.13 MB Elisp: cold self-insert and final-line fontification and paren work in batch
- visit edit save 100 MB, visit edit save 1 GB: one character replaced and saved in batch

### Syntax, font-lock, search and everyday batch commands

| Workload | Romacs | GNU Emacs | Neomacs | vs GNU Emacs | vs Neomacs |
| --- | ---: | ---: | ---: | ---: | ---: |
| syntax-ppss xdisp.c GNU cc-mode (reference) | 649 µs | 278 ms | 69.1 ms | **428×** | **106×** |
| syntax-ppss xdisp.c c-ts-mode | 610 µs | 258 ms | 53.5 ms | **423×** | **88×** |
| forward-comment xdisp.c c-ts-mode | 8.36 ms | 1.75 s | 646 ms | **209×** | **77×** |
| forward-comment xdisp.c GNU cc-mode (reference) | 10.3 ms | 1.7 s | 801 ms | **165×** | **78×** |
| syntax-ppss fileio.c c-ts-mode | 447 µs | 52.9 ms | 12.5 ms | **119×** | **28×** |
| syntax-ppss fileio.c GNU cc-mode (reference) | 419 µs | 49 ms | 17.9 ms | **117×** | **43×** |
| font-lock-ensure fileio.c GNU cc-mode (reference) | 78.8 ms | 1.99 s | 1.46 s | **25×** | **19×** |
| syntax-ppss subr.el emacs-lisp-mode | 14.2 ms | 283 ms | 64.5 ms | **20×** | **4.6×** |
| forward-comment fileio.c c-ts-mode | 7.64 ms | 64.7 ms | 25.1 ms | **8.5×** | **3.3×** |
| forward-comment fileio.c GNU cc-mode (reference) | 6.06 ms | 51.3 ms | 25.2 ms | **8.5×** | **4.2×** |
| scan-lists xdisp.c c-ts-mode | 45.3 ms | 253 ms | 93.4 ms | **5.6×** | **2.1×** |
| scan-lists xdisp.c GNU cc-mode (reference) | 48.9 ms | 263 ms | 110 ms | **5.4×** | **2.3×** |
| forward-comment subr.el emacs-lisp-mode | 22 ms | 86.7 ms | 34.3 ms | **3.9×** | **1.6×** |
| scan-lists subr.el emacs-lisp-mode | 5.23 ms | 17.3 ms | 6.76 ms | **3.3×** | **1.3×** |
| key in the middle fileio.c c-ts-mode | 178 ms | 516 ms | 367 ms | **2.9×** | **2.1×** |
| scan-lists fileio.c GNU cc-mode (reference) | 10.4 ms | 29.8 ms | 12.2 ms | **2.9×** | **1.2×** |
| key in the middle xdisp.c c-ts-mode | 114 ms | 306 ms | 262 ms | **2.7×** | **2.3×** |
| font-lock-ensure subr.el emacs-lisp-mode | 101 ms | 254 ms | 98.5 ms | **2.5×** | 0.98× |
| describe-function find-file | 42.1 ms | 106 ms | 42.9 ms | **2.5×** | 1.0× |
| scan-lists fileio.c c-ts-mode | 14.6 ms | 33.7 ms | 15.7 ms | **2.3×** | **1.1×** |
| font-lock-ensure xdisp.c c-ts-mode | 367 ms | 695 ms | 782 ms | **1.9×** | **2.1×** |
| font-lock-ensure fileio.c c-ts-mode | 86.2 ms | 153 ms | 184 ms | **1.8×** | **2.1×** |
| occur xdisp.c | 13.7 ms | 23.6 ms | 21.8 ms | **1.7×** | **1.6×** |
| key in the middle subr.el emacs-lisp-mode | 1.42 ms | 868 µs | 2.23 ms | 0.61× | **1.6×** |
| key in the middle xdisp.c GNU cc-mode (reference) | 122 ms | 42.4 ms | 42.7 ms | 0.35× | 0.35× |
| key in the middle fileio.c GNU cc-mode (reference) | 152 ms | 39.6 ms | 26.3 ms | 0.26× | 0.17× |
| startup -Q --batch | 1.51 s | 189 ms | 167 ms | 0.12× | 0.11× |
| dired 5000 files | TBD | 635 ms | 2.38 s | — | — |
| project-find-regexp repo | TBD | 7.38 s | 4.86 s | — | — |
| shell-command 20 runs | TBD | 1.23 s | 726 ms | — | — |
| font-lock-ensure ORG-NEWS | TBD | 243 ms | 273 ms | — | — |

- startup -Q --batch: process start to exit
- dired 5000 files, project-find-regexp repo, shell-command 20 runs: the body alone; Romacs: TBD, synchronous processes (call-process) are not ported to Windows yet
- occur xdisp.c, describe-function find-file: the body alone
- font-lock-ensure ORG-NEWS: the body alone; Romacs: TBD, Org asks for user-uid, which the port does not answer on Windows yet
- syntax-ppss subr.el emacs-lisp-mode, syntax-ppss fileio.c GNU cc-mode (reference), syntax-ppss xdisp.c GNU cc-mode (reference) and 2 more: 10 edits near the start, each then (syntax-ppss (point-max))
- scan-lists subr.el emacs-lisp-mode, scan-lists fileio.c GNU cc-mode (reference), scan-lists xdisp.c GNU cc-mode (reference) and 2 more: 500 times out of the top-level form around the middle, both ways
- forward-comment subr.el emacs-lisp-mode, forward-comment fileio.c GNU cc-mode (reference), forward-comment xdisp.c GNU cc-mode (reference) and 2 more: 1000 times over the file's leading comments and back
- key in the middle subr.el emacs-lisp-mode, key in the middle fileio.c GNU cc-mode (reference), key in the middle xdisp.c GNU cc-mode (reference) and 2 more: 20 self-inserted keys, each line refontified and its paren shown
- font-lock-ensure subr.el emacs-lisp-mode, font-lock-ensure fileio.c c-ts-mode, font-lock-ensure xdisp.c c-ts-mode: the whole buffer, the mode just turned on
- font-lock-ensure fileio.c GNU cc-mode (reference): the whole buffer, the mode just turned on; results differ: Romacs 1, GNU Emacs 0, Neomacs 0

### Lisp call paths, primitives and uncompiled code

| Workload | Romacs | GNU Emacs | Neomacs | vs GNU Emacs | vs Neomacs |
| --- | ---: | ---: | ---: | ---: | ---: |
| uncompiled dolist 10 | 120 ns | 5.79 µs | 2.46 µs | **48×** | **21×** |
| uncompiled named call | 13.6 ns | 480 ns | 170 ns | **35×** | **13×** |
| uncompiled arithmetic | 13.5 ns | 381 ns | 212 ns | **28×** | **16×** |
| micro named call | 5.63 ns | 17.5 ns | 14 ns | **3.1×** | **2.5×** |
| prim plist-get | 28.5 ns | 36.8 ns | 18.4 ns | **1.3×** | 0.65× |
| prim assq | 21.5 ns | 25.9 ns | 12.5 ns | **1.2×** | 0.58× |
| micro dolist + funcall 10 | 187 ns | 224 ns | 146 ns | **1.2×** | 0.78× |
| micro closure call | 11.4 ns | 13.2 ns | 18.3 ns | **1.2×** | **1.6×** |
| micro mapcar 10 | TBD | 943 ns | 257 ns | — | — |
| prim gethash | TBD | 33.5 ns | 19.8 ns | — | — |
| prim puthash | TBD | 33.3 ns | 27.8 ns | — | — |
| prim format | TBD | 516 ns | 119 ns | — | — |
| prim concat | TBD | 251 ns | 65.4 ns | — | — |
| prim string-match | TBD | 207 ns | 206 ns | — | — |
| prim intern | TBD | 31.8 ns | 41.7 ns | — | — |
| prim insert + delete-char | TBD | 1.1 µs | 788 ns | — | — |

- micro named call: (m-id i); GNU and Neomacs byte-compiled, Romacs from source
- micro closure call: (funcall f0 i); GNU and Neomacs byte-compiled, Romacs from source
- micro mapcar 10: (mapcar f0 l); GNU and Neomacs byte-compiled, Romacs from source; Romacs: crashed: its evaluator thread ran out of native stack in a long loop of Lisp loaded from source, a Windows defect this benchmark found
- micro dolist + funcall 10: (dolist (x l) (funcall f0 x)); GNU and Neomacs byte-compiled, Romacs from source
- prim gethash: (gethash (% i 1000) m-h); GNU and Neomacs byte-compiled, Romacs from source; Romacs: crashed: its evaluator thread overflowed its native stack, a Windows defect this benchmark found
- prim puthash: (puthash (% i 1000) i m-h); GNU and Neomacs byte-compiled, Romacs from source; Romacs: crashed: its evaluator thread overflowed its native stack, a Windows defect this benchmark found
- prim assq: (assq 'j m-al); GNU and Neomacs byte-compiled, Romacs from source
- prim plist-get: (plist-get m-pl :j); GNU and Neomacs byte-compiled, Romacs from source
- prim format: (format "%d-%s" i "x"); GNU and Neomacs byte-compiled, Romacs from source; Romacs: crashed: its evaluator thread ran out of native stack in a long loop of Lisp loaded from source, a Windows defect this benchmark found
- prim concat: (concat (car m-s) "_row"); GNU and Neomacs byte-compiled, Romacs from source; Romacs: crashed: its evaluator thread ran out of native stack in a long loop of Lisp loaded from source, a Windows defect this benchmark found
- prim string-match: (string-match "_\\([a-z]+\\)_" "glyph_row_struct"); GNU and Neomacs byte-compiled, Romacs from source; Romacs: crashed: its evaluator thread overflowed its native stack, a Windows defect this benchmark found
- prim intern: (intern "glyph_row"); GNU and Neomacs byte-compiled, Romacs from source; Romacs: crashed: its evaluator thread overflowed its native stack, a Windows defect this benchmark found
- prim insert + delete-char: (let ((buffer-undo-list t)) (insert "x") (delete-char -1)); GNU and Neomacs byte-compiled, Romacs from source; Romacs: crashed: its evaluator thread ran out of native stack in a long loop of Lisp loaded from source, a Windows defect this benchmark found
- uncompiled arithmetic: (setq s (+ s (% i 97))); every engine from source
- uncompiled named call: (m-id i); every engine from source
- uncompiled dolist 10: (dolist (x l) (setq s (+ s x))); every engine from source

### Pure-Lisp compute: GNU ELPA elisp-benchmarks 1.16

| Workload | Romacs | GNU Emacs | Neomacs | vs GNU Emacs | vs Neomacs |
| --- | ---: | ---: | ---: | ---: | ---: |
| elb fibn-rec | 1.35 s | 2.42 s | 719 ms | **1.8×** | 0.53× |
| elb smie | 1.28 s | 2.17 s | 796 ms | **1.7×** | 0.62× |
| elb fibn-tc | 1.39 s | 2.28 s | 735 ms | **1.6×** | 0.53× |
| elb fibn | 1.2 s | 1.65 s | 111 ms | **1.4×** | 0.09× |
| elb font-lock | 597 ms | 792 ms | 353 ms | **1.3×** | 0.59× |
| elb flet | 4.15 s | 5.41 s | 864 ms | **1.3×** | 0.21× |
| elb inclist | 8.1 s | 9.14 s | 1.36 s | **1.1×** | 0.17× |
| elb listlen-tc | 2.08 s | 2.13 s | 3.14 s | 1.0× | **1.5×** |
| elb pcase | 5.65 s | 5.67 s | 467 ms | 1.0× | 0.08× |
| elb bubble | 3.93 s | 3.1 s | 667 ms | 0.79× | 0.17× |
| elb bubble-no-cons | TBD | 6.99 s | 489 ms | — | — |
| elb bytecomp | TBD | 1.42 s | 1.66 s | — | — |
| elb dhrystone | TBD | 3.77 s | 1.52 s | — | — |
| elb eieio | TBD | 1.23 s | 876 ms | — | — |
| elb fibn-named-let | TBD | 1.95 s | 176 ms | — | — |
| elb inclist-type-hints | TBD | 9.9 s | 1.37 s | — | — |
| elb map-closure | TBD | 3.98 s | 991 ms | — | — |
| elb nbody | TBD | 3.69 s | 622 ms | — | — |
| elb pack-unpack | TBD | 366 ms | 205 ms | — | — |
| elb pack-unpack-old | TBD | 677 ms | 568 ms | — | — |
| elb pidigits | TBD | 8.63 s | 2.64 s | — | — |
| elb scroll | TBD | 561 ms | TBD | — | — |

- elb bubble, elb fibn, elb fibn-rec and 7 more: GNU and Neomacs byte-compiled, Romacs from source; no GNU native column, as this GNU cannot compile natively at run time
- elb bubble-no-cons, elb dhrystone, elb eieio and 7 more: GNU and Neomacs byte-compiled, Romacs from source; no GNU native column, as this GNU cannot compile natively at run time; Romacs: crashed: its evaluator thread ran out of native stack in a long loop of Lisp loaded from source, a Windows defect this benchmark found
- elb bytecomp: GNU and Neomacs byte-compiled, Romacs from source; no GNU native column, as this GNU cannot compile natively at run time; Romacs: reported "Error: Symbol’s function definition is void: make-byte-code"
- elb scroll: GNU and Neomacs byte-compiled, Romacs from source; no GNU native column, as this GNU cannot compile natively at run time; Romacs: no elb-scroll-entry; Neomacs: refused: no result (exit 4294967295): 'Cannot resize the root window of a frame'

### Not measured on Windows yet

| Workload | Romacs | GNU Emacs | Neomacs | Why |
| --- | ---: | ---: | ---: | --- |
| launch to first paint | TBD | TBD | TBD | first paint is reported by Romacs alone (--trace-latency); no first-paint probe for GNU or Neomacs on Windows yet |
| vc-print-root-log whole history | TBD | TBD | TBD | needs a clone of GNU's whole history; not measured on Windows yet |
| type during keep-lines 6.5 MB | TBD | TBD | TBD | Romacs runs the job in a worker VM, and Windows has no worker VMs yet |
| stream 100-byte chunk into 1 MB chat | TBD | TBD | TBD | needs worker VMs and the gptel and markdown-mode packages; not measured on Windows yet |
| stream 100-byte chunk into 100 MB chat | TBD | TBD | TBD | needs worker VMs and the gptel and markdown-mode packages; not measured on Windows yet |
| type while two 1 MB chats stream | TBD | TBD | TBD | needs worker VMs and the gptel and markdown-mode packages; not measured on Windows yet |
| mail (romacs-mail vs notmuch) | TBD | TBD | TBD | romacs-mail is not built on Windows yet |

### Same `gc-cons-threshold` in every engine

The batch rows where collection could matter, run again with every engine's
`gc-cons-threshold` at Romacs's 128 MiB (`--gc-cons-threshold 134217728`),
beside the main run, where each engine had its own.

Equalizing it moves GNU, and only in a few rows.  GNU's `occur` falls from
23.6 to 6.53 ms and overtakes Romacs's 12.6 ms; `keep-lines` on the plain
corpus falls from 9.03 to 6.6 s, still 65 times Romacs's 101 ms; the
uncompiled loop's 48× becomes 36×.  The syntax, font-lock, typing,
large-file and elisp-benchmarks rows stay within noise, and so do the batch
rows of the README's table.  The GUI rows were not run again.

Medians of the same row differ between runs on this laptop by up to about a
third in small rows: Romacs's batch startup, whose threshold was 128 MiB both
times, took 1.51 s in the main run and 1.15 s in this one.

| Workload | Romacs (128 MiB both runs) | GNU Emacs (800 KB → 128 MiB) | Neomacs (800 KB → 128 MiB) | vs GNU, before → after | vs Neomacs, before → after |
| --- | ---: | ---: | ---: | ---: | ---: |
| startup -Q --batch | 1.51 s → 1.15 s | 189 ms → 143 ms | 167 ms → 162 ms | 0.12× → 0.12× | 0.11× → 0.14× |
| occur xdisp.c | 13.7 ms → 12.6 ms | 23.6 ms → 6.53 ms | 21.8 ms → 11 ms | **1.7×** → 0.52× | **1.6×** → 0.87× |
| describe-function find-file | 42.1 ms → 26.7 ms | 106 ms → 69.6 ms | 42.9 ms → 34 ms | **2.5×** → **2.6×** | 1.0× → **1.3×** |
| syntax-ppss xdisp.c c-ts-mode | 610 µs → 617 µs | 258 ms → 257 ms | 53.5 ms → 58.3 ms | **423×** → **416×** | **88×** → **94×** |
| scan-lists xdisp.c c-ts-mode | 45.3 ms → 44.9 ms | 253 ms → 252 ms | 93.4 ms → 92.5 ms | **5.6×** → **5.6×** | **2.1×** → **2.1×** |
| key in the middle xdisp.c c-ts-mode | 114 ms → 114 ms | 306 ms → 296 ms | 262 ms → 220 ms | **2.7×** → **2.6×** | **2.3×** → **1.9×** |
| font-lock-ensure xdisp.c c-ts-mode | 367 ms → 364 ms | 695 ms → 661 ms | 782 ms → 785 ms | **1.9×** → **1.8×** | **2.1×** → **2.2×** |
| uncompiled dolist 10 | 120 ns → 120 ns | 5.79 µs → 4.32 µs | 2.46 µs → 2.4 µs | **48×** → **36×** | **21×** → **20×** |
| elb pcase | 5.65 s → 5.28 s | 5.67 s → 5.14 s | 467 ms → 447 ms | 1.0× → 0.97× | 0.08× → 0.08× |
| elb inclist | 8.1 s → 7.89 s | 9.14 s → 8.9 s | 1.36 s → 1.06 s | **1.1×** → **1.1×** | 0.17× → 0.13× |
| elb smie | 1.28 s → 1.28 s | 2.17 s → 2.12 s | 796 ms → 807 ms | **1.7×** → **1.7×** | 0.62× → 0.63× |
| keep-lines 23.4 MB plain | 108 ms → 101 ms | 9.03 s → 6.6 s | 9.52 s → 9.3 s | **84×** → **65×** | **88×** → **92×** |
| keep-lines 23.4 MB 20K occur markers | 391 ms → 382 ms | 28 s → 33.1 s | 35.9 s → 38.1 s | **72×** → **86×** | **92×** → **100×** |
| first M-> in 8.13 MB Elisp | 64.1 ms → 63.9 ms | 518 ms → 504 ms | 102 ms → 92.3 ms | **8.1×** → **7.9×** | **1.6×** → **1.4×** |
| visit edit save 100 MB | 167 ms → 171 ms | 247 ms → 245 ms | 515 ms → 529 ms | **1.5×** → **1.4×** | **3.1×** → **3.1×** |

## What the run found

In Romacs on Windows, each a TBD or a crash in the tables above:

- **The evaluator thread overflows its native stack in long loops of Lisp
  loaded from source.**  Eight micro rows and ten elisp-benchmarks members
  crash with `thread 'romacs-evaluator' has overflowed its stack` or
  `native stack exhausted during Lisp evaluation`.  The micro loop
  `(gethash (% i 1000) m-h)` runs 400,000 iterations and crashes at
  700,000, and a lower `gc-cons-threshold` does not make it crash sooner.
  Upstream's Romacs loads the same files from its compiled store; whether
  that or something of Windows's own is the cause is not known yet.
- **Synchronous processes are not ported yet.**  `call-process` fails to open
  `/dev/null`, so `dired`, `shell-command-to-string` and
  `project-find-regexp` have no Romacs figure.
- **Org asks for `user-uid`**, which the port refuses on Windows, so Org
  cannot fontify `ORG-NEWS`.
- **No world image yet.**  Every start loads GNU's Lisp from source: 1.5 s
  for `-Q --batch` against GNU's 0.19 s, and 2.0 s to an idle window against
  GNU's 0.41 s.

In Neomacs, the `scroll` member of elisp-benchmarks stops in batch with
"Cannot resize the root window of a frame", and the cycled-theme row stops
with "Cannot open load file" while it loads the themes it cycles through.
