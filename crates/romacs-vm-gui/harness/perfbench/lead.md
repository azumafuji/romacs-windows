# Romacs

**An experiment in unconstrained personal computing.**

[Install on Linux](#install) · [First steps](#first-steps) · [Benchmarks](#comparison-with-similar-programs) · [Build from source](#build-and-run) · [Find the code](ARCHITECTURE.md)

![YouTube playing Mozart (Hardstyle Remix) beside the Romacs landing screen in a single frame](https://romacs.org/screenshots/romacs-intro.webp)

We want a computing environment where everything is live, everything is
programmable, and everything is yours to change.

We speak Emacs Lisp and inherited the hacker spirit of Emacs. GNU Emacs
compatibility is welcome, but it does not dictate our direction.

We want Mozart Hardstyle in a buffer. We want Elden Ring with `C-g` as dodge roll.

And we want it **obscenely fast**.

We want to push the limits of modern hardware, question every millisecond of
latency, and see just how much performance we can squeeze out of a fully
programmable environment. There is no such thing as fast enough.

> The pursuit of excellence does not need justification.
>
> — [Mitchell Hashimoto](https://x.com/mitchellh/status/2074225453217505494)

**Romacs is our attempt.**

## Comparison with similar programs

You folded 250,000 lines. Why should `C-n` care which ones are bold?

We ask where `invisible` changes and skip the whole fold in one go.

| What we timed | Romacs | GNU Emacs 31.1 | Neomacs 0.0.22 |
| --- | ---: | ---: | ---: |
| `next-line` 48 times across highlighted folds of 250,000 lines each | **326 µs** | 4.00 s · **12,273×** | 5.24 s · **16,079×** |
| Eglot’s Imenu callback on a prepared reply with 10 declarations from minified Shiki JS | **396 µs** | 2.65 s · **6,698×** | 4.43 s · **11,171×** |
| Jump between build log buttons 64 times across 100,000 `face` overlays | **457 µs** | 2.68 s · **5,861×** | 4.11 s · **8,980×** |
| Edit the summary and query a distant paragraph 3 times in Org (180,000 entries, no headings, warm) | **957 µs** | 8.03 s · **8,384×** | 8.06 s · **8,419×** |
| Jump to 64 known positions and read the column in a JSON log (4 ASCII lines, ≈16 MiB each, under load) | **148 µs** | 1.44 s · **9,774×** | 9.59 s · **65,002×** |

December 16, 2026. One pass per editor in prepared buffers, excluding
setup and display. Times cover the whole row. Multipliers divide each
editor’s unrounded time by ours.

And on screen? One `next-line` over a highlighted fold that size took
**7.82 ms** in Romacs, 112.83 ms in GNU and 16.47 ms in Neomacs
([median of five](doc/benchmarks.md#the-fold-on-screen), from key dispatch
to the first Wayland capture showing the cursor move).

[How we measured, and where we lost](doc/benchmarks.md#editing-at-scale)

<details>
<summary>Earlier run against pinned GNU Emacs 32.0.50</summary>

| | Romacs | GNU Emacs | |
| --- | ---: | ---: | ---: |
| Syntax parse a 40K-line C file (10 edits) | **{{syntax-xdisp-ts-romacs}}** | {{syntax-xdisp-ts-gnu}} | **{{syntax-xdisp-ts-speedup}}** |
| Open a {{open-big-size}} C header, UI freeze | **{{open-big-block-romacs}}** | {{open-big-block-gnu}} | **{{open-big-block-speedup}}** |
| Fuzzy file-find across 5,000 files (`C-x C-f`) | **{{findfile-5000-romacs}}** | {{findfile-5000-gnu}} | **{{findfile-5000-speedup}}** |
| Type a key in a 40K-line C file | **{{key-xdisp-ts-romacs}}** | {{key-xdisp-ts-gnu}} | **{{key-xdisp-ts-speedup}}** |
| Fontify a 40K-line C file | **{{fontify-xdisp-ts-romacs}}** | {{fontify-xdisp-ts-gnu}} | **{{fontify-xdisp-ts-speedup}}** |
| Open a {{open-big-size}} C header | **{{open-big-romacs}}** | {{open-big-gnu}} | **{{open-big-speedup}}** |
| Open a 40K-line C file | **{{open-xdisp-romacs}}** | {{open-xdisp-gnu}} | **{{open-xdisp-speedup}}** |

Full results, losses included: [doc/benchmarks.md](doc/benchmarks.md).

</details>
