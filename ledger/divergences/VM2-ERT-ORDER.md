## Ordered ERT measurement

| # | Mechanism | GNU | Romacs | Why |
|---|---|---|---|---|
| VM2-ERT-ORDER | MEASUREMENT REGIME: retained failed bindings prefix | GNU aborts a failed loadup dependency. | With `--bootstrap ordered` the harness may continue after a `bindings.el` failure only for `(void-function map-keymap)` at form 129, line 1225. Other failures stop the chain. | This diagnostic keeps `bound-and-true-p` available to `easy-mmode.el`. [`retained_prefix_requires_exact_outer_failure`](../../crates/romacs-gnu-tests/src/main.rs) checks the exception. These runs do not count toward STANDARD WARM or bootstrap acceptance. | <!-- symbols: map-keymap, bound-and-true-p -->
