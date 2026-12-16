## Observable by a package: syntax summaries

| # | Scope | GNU | VM2 | Reason / evidence |
|---|---|---|---|---|
| VM2-SYNTAX-SUMMARIES | Long syntax scans | Each call scans characters from FROM until it reaches its stop. `syntax-ppss` also caches parse states in syntax.el. | On multibyte text of at least four leaves, `parse-partial-sexp` can combine summaries of complete spans between its end leaves. STOPBEFORE and COMMENTSTOP still use the scanner. With property lookup, the propertization frontier must be past TO. When TARGETDEPTH is given, only spans whose depth range excludes a possible stop can be skipped. The scanner supplies the final state and point. | An edit can reuse unchanged spans. See `crates/romacs-vm/src/syntax_index/parse.rs`, `syntax_summary.rs`, the target-depth comparisons in `syntax_index/parse_tests.rs` and `tests/syntax_summaries.rs` against pinned GNU. | <!-- symbols: parse-partial-sexp, syntax-ppss, scan-sexps, modify-syntax-entry -->

A forward `scan-lists` or `scan-sexps`, any COUNT, DEPTH and FROM, folds
the same index at leaf boundaries (`crates/romacs-vm/src/syntax_index/forward.rs`,
`syntax_summary/lists.rs`). A span folds on one of two summaries: an
excursion, keyed by the scanner's mode alone, where the scan's depth stays
at 1 or more across it (no count event, floor or last-good move); or an
exact entry, keyed by mode, depth and floor, which carries its count events
and relative last-good position, where it makes fewer events than the scan
has left. Elsewhere the scanner reads on with the live count. Where
`syntax-table` properties are honoured, only text wholly below
`syntax-propertize--done` folds: the scan stops for
`internal--syntax-propertize` where GNU's does, with GNU's arguments, and
folds again after each call up to the new frontier. A leaf's summary is made
when a scan reaches it below the frontier, by the one scan that reads it;
the first scan after an edit reads plainly where the frontier lies inside
a leaf. A scan that ends within its first 1,024 steps never consults the
index, a stop for `internal--syntax-propertize` in between included (the
steps left go on after it); a scan whose COUNT exceeds the characters from
FROM to ZV, over four leaves or more, consults it from the start, as on
beta. A list scan cuts the partition into leaves and checks its cuts as it
goes. A parse with a depth stop prepares at most 16 leaves ahead of each
cold stretch and can reuse the entire checked range on a warm scan. Without
a depth stop, a parse of a text of 1,024 leaves or fewer, or one that reads
a sixteenth of the text or more, cuts and checks all of it once. Other
parses prepare the leaves they read. Values, errors and the order and
arguments of every stop for Lisp are the scanner's.

The index keeps up to four contexts. Each names the table by its serial
and records `comment-end-can-be-escaped` and `parse-sexp-lookup-properties`.
Each context checks its leaf ends with its own table. Changing the table or
a parent invalidates that context. A `syntax-table` text property edit
invalidates the affected span. Property lookup also checks the global
char-table and watched property-cons write counts.

Parses and forward list scans both check the write count for descriptor
conses watched when installed in char tables, including by `aset`,
`set-char-table-range` and thaw. Changing one through an alias with
`setcar` invalidates cached contexts on next use, even in unrelated
buffers. A live image carries the marks and counts together. See
`prim/leaf/syntax_scan/tests.rs`, `frozen/frozen_tests.rs` and
`tests/live_image.rs` in the VM.

`romacs-inhibit-syntax-summaries` uses the ordinary scanner.
`romacs-syntax-summaries-check` compares the two and signals on a mismatch.
The long parses that `syntax-ppss` makes from its own cached states use the
same machinery.

`romacs-syntax-summaries-stats` counts forward list scans per run (a scan
stopped for Lisp counts again when it goes on) in `:list-served` and
`:list-declined` (`short`, `properties` for the frontier inside a leaf,
`inhibited`, `quit`), the spans folded by kind in `:folds`, the
characters they held in `:skipped` and, of those, the ones folded on
summaries made before the call in `:reused`, and `:evictions`,
`:context-switches`, `:context-evictions`, `:context-invalidations` and
`:unsafe-cuts`. Quit is asked on entry, before the scan's setup, and
after every fold, as GNU's `maybe_quit` before a scan; every probe is a commit point: no change to the index is under way when
one is asked, so the summaries a run made before a poll stops it stay (a
derived cache made from the real text, as a completed run would leave
it), and the scan goes on, if nothing quits, where it stopped.
The summary inhibition and checking options also apply to this path.
