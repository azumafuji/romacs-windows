## Recursive source loads

| # | Operation | GNU | Romacs | Evidence |
|---|---|---|---|---|
| VM2-LOAD2 | A feature requires itself before calling `provide` | `require` counts active requests for that feature and reports a recursive require naming the feature. | The loader counts active loads of the same canonical file and reports a recursive load naming the file. It also caps total source nesting at 128. | For a single file requiring itself, both run its body four times. Compare GNU `src/fns.c` and `src/lread.c` with [source admission](../../crates/romacs-vm/src/loader/source.rs). The [load tests](../../crates/romacs-vm/tests/real_ert_load.rs) check a recursive `load` against GNU. | <!-- symbols: load, require -->

A file can load again before it finishes. If A requires B before providing A,
and B provides B before requiring A, both editors run A twice and load both
features successfully.
