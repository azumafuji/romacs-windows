# The Emacs Lisp machine

The editor and the batch host both run on this crate. To change a command,
[look in Lisp first](../../lisp/). To see how a form runs, follow it below.
For the display and process boundaries see [the repository map](../../ARCHITECTURE.md).

## Follow a form

Try `(+ 20 22)` from the repository root. The first command evaluates it.
The second shows the compiler's instructions for the form alone.

```sh
cargo build --profile gate --locked --offline -p romacs-vm --bin romacs-vm
vm="${CARGO_TARGET_DIR:-target}/gate/romacs-vm"
printf '%s\n' '(+ 20 22)' | "$vm" --source
printf '%s\n' '(+ 20 22)' | "$vm" --source --dump-ir
```

1. [main.rs](src/main.rs) reads the request. [vm_init.rs](src/vm_init.rs)
   builds the machine. Source evaluation loads the Lisp prelude in
   [this order](src/prims/mod.rs). The IR-only path skips the prelude.
2. [handle.rs](src/handle.rs) exposes `Vm::eval_source`.
   [The reader](src/reader/mod.rs) reads top-level forms in order.
   [Expansion](src/expand.rs), [compilation](src/compile.rs) and
   [the intermediate representation](src/ir.rs) turn a form into a function.
3. [threaded.rs](src/threaded.rs) drives execution.
   [Instructions](src/threaded/inst.rs) are lowered from the readable IR.
   The [execution modules](src/threaded/) handle calls, returns, signals
   and unwinding. [Registers](src/registers.rs) keep active values reachable.
4. [Primitive dispatch](src/prim/dispatch.rs) connects Lisp names to native
   operations. Search for the name in [prims/](src/prims/). A primitive
   gets the [leaf operations](src/prim/leaf/) it can perform directly.
   For a Lisp callback, return [`Step::Call`](src/prim.rs) with the live
   values in `saved`, or use a [Lisp loop](../../lisp/vm/prelude.el).
5. Results cross [the heap boundary](src/handle.rs) as a `Local` borrowing
   the VM. Root values that must survive another evaluation or collection.
   [The collector](src/gc.rs) traces and rewrites those references.

## Find the owner

| When changing | Start here |
| --- | --- |
| Machine state and initialization | [Vm](src/lib.rs), [constructor](src/vm_init.rs) |
| Files, features, autoloads | [Loader](src/loader.rs), [autoload](src/autoload.rs), [compiled Lisp](src/compiled_lisp/) |
| Startup or persisted sessions | [Worlds](src/world/), [editor loadup](../romacs-vm-gui/src/loadup.rs), [session restore](../../lisp/romacs/session/restart/warm-restart.el) |
| Keyboard input and waiting | [Key sequences](src/command_loop/keyseq.rs), [parked turns](src/park.rs), [write claims](../romacs-core/src/claims.rs) |
| Child process output | [Channel](src/subprocess/channel.rs) holds pending bytes and decoder state. [Process reads](src/prim/leaf/process/io.rs) feed the [decoder](src/prim/leaf/coding_safe.rs) through EOF. See [process read tests](../../test/romacs/lisp/process-read-tests.el). |
| Buffers and their contents | [Buffer identity](src/buffer.rs), [text operations](src/text.rs), [versioned store](../romacs-store/) |
| New native behavior | [Declarations](src/prims/), [leaf interface](src/prim/leaf.rs), [primitive contract](src/prim.rs) |
| How help finds Rust definitions | [Primitive registry](build/registry.rs), [declaration headers](build/header.rs), [variable sources](build/variables.rs) |
| A primitive that predates `defsubr!` | [Names and argument counts](src/legacy_prim/registry.rs), [native operations](src/legacy_prim.rs) |
| Numbers, timestamps and formatted text | [Arithmetic](src/numbers.rs), [time values](src/prims/time_value.rs), [format strings](src/format.rs) |
| A callback from a primitive | [`sort`](src/prims/leaf_sequences.rs) saves its values in [traced registers](src/threaded/continuation.rs). The [register tests](src/threaded/register_tests.rs) collect inside the comparator. |
| A value held on the native stack | [Native root frames](src/gc/roots.rs), [registers](src/registers.rs), [rooting types](../romacs-brand/) |
| When a collection runs | [Allocation thresholds](src/gc/accounting.rs), [finalizers and hooks](src/gc/aftermath.rs) |
| What survives collection | [Marking](src/gc/mark.rs), [object traversal](src/gc_mark/trace.rs), [compaction](src/gc/compact.rs) |
| A write missed by the collector | [Table stores](src/table.rs), [dirty cards](src/table/generations.rs), [hash writes](src/table/barrier.rs) |
| HTML or XML | [Plain Rust parsers](../romacs-core/src/markup/), [Lisp conversion](src/prims/xml.rs) |
| A behavior that differs from GNU | [Divergences by ID](../../ledger/divergences/), [the pinned oracle](../../ledger/parity-reference.toml) |

## Check a change

Read [the local rules](AGENTS.md). Use one integration target while editing,
for example `cargo test --profile gate --locked --offline -p romacs-vm --test heap_boundary`.
For a broader run use the [grouped targets](../../doc/testing.md#rust) to avoid
building every test file twice.

```sh
cargo nextest run --cargo-profile gate --locked --offline -p romacs-vm $(python3 tools/lib/test_modules.py targets romacs-vm)
```

## Source and agent requests

`romacs-vm --source` evaluates UTF-8 source on stdin, sequentially by top-level
form, on the VM's Lisp prelude (`mapcar` and the rest). The prelude's runtime
tree must be discoverable. A build in the usual target directory or an
installed binary finds it. For a copied binary set `ROMACS_RUNTIME_ROOT` to
the checkout root. `--source --dump-ir` prints readable optimized IR without executing it,
on the bare VM, so it shows the form's functions alone.
`Vm::read_source`, `Vm::compile_source` and `Vm::eval_source` expose these paths.
The historical already-read JSON form transport remains available. JSON numbers
may be integers or floats, strings denote symbols, arrays denote lists, and
literal strings and vectors use `{"string":"text"}` / `{"vector":[1,2]}`.

`--eval-stream` accepts newline-delimited JSON and flushes one reply per request.
Definitions and globals persist. Source replies retain the printed `value` field
and add a structured `result`. Requests can also register fixed-arity prepared
lambdas or named calls, invoke handles, inspect their IR, or submit a batch.

```json
{"source":"(defun twice (x) (* x 2))"}
{"prepare":"twice","arity":1}
{"invoke":0,"args":[21]}
{"prepare":"(lambda (x y) (+ x y))"}
{"invoke":1,"args":[20,22]}
{"ir_handle":1}
{"source":"(+ 1 2)","ir":true}
{"batch":[{"source":"(setq state 7)"},{"invoke":0,"args":[9]}]}
```

Handles are VM-local, never recycled, and survive cache clearing. Macro or special
binding changes revalidate/recompile their dependencies. Prepared lambdas have
fixed arity and no enclosing lexical captures. Ordinary Lisp functions still
support optional/rest parameters.

Invocation arguments use JSON numbers/strings/booleans/null, `{"symbol":"name"}`,
`{"list":[...]}` or `{"vector":[...]}`. Typed results distinguish integers, floats,
symbols, strings, bytes, conses, vectors, functions and buffers. Float results
include their binary64 bits. Nonfinite numeric JSON values are null with the
bits retaining the exact value. Batches run in order. An error occupies its
own reply element. Earlier effects remain and subsequent requests still run.

Treat input as trusted local code. It can launch programs.

## [Source IR cache](src/source_cache.rs)

The source key binds exact source text, cache ABI and the compiler fingerprint
(all crate Rust sources, build inputs, toolchain, target and features). Entries
retain compiled IR and version/status guards. Macro dependencies include expanded
symbols and constant-expansion contents. Arbitrary state-dependent expansion
code recompiles. No global
constant inlining is implemented, so global values remain runtime slot reads.

Mutable quoted/string/vector literals are conservatively excluded from source
reuse to avoid sharing a mutated literal on a later read. Prepared functions
retain their literal identity across invocations.

In Lisp, `(eval-cache-stats)` returns
`[hits compilations invalidations disk-hits entries]`.
`(eval-cache-entries)` returns sorted source keys. `(eval-cache-clear)` clears
in-memory lookups. Compiled functions referenced by closures remain live.

## Oracle fixture portability

`tests/fixtures/` contains maintained test inputs and GNU observations.
Keep run logs and timing reports outside the source tree.

Recording executable paths and diagnostic home prefixes are redacted as
`<recording-path-redacted>` and `<recording-home>`. Executable hashes, GNU
revisions, forms, outputs and conditions remain authoritative. These
placeholders describe metadata and cannot be executed.
