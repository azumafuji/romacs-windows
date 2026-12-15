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

### GNU Emacs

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
