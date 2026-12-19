# tikv-jemalloc-sys 0.7.1, as Romacs carries it

This directory is the `tikv-jemalloc-sys` crate (MIT or Apache-2.0,
`LICENSE-MIT` and `LICENSE-APACHE`) as crates.io publishes it, with
jemalloc (BSD, `jemalloc/COPYING`) inside, patched and cut down. The
workspace's `[patch.crates-io]` points `tikv-jemalloc-sys` here; `exclude`
keeps it out of the workspace.

| | |
|---|---|
| Version | 0.7.1+5.3.1-0-g81034ce1f1373e37dc865038e1bc8eeecf559ce8 |
| SHA-256 of the published crate | 1a2825c78386b4ae0314074867860ba9577875de945f05992c38815cbec327f0 |
| Its source | github.com/tikv/jemallocator, `jemalloc-sys/`, commit 0e9129157d261cf6bda86d5dcd9eba94f3cd0f96 |
| jemalloc | 5.3.1, commit 81034ce1f1373e37dc865038e1bc8eeecf559ce8 |

## Why it exists

The published crate does not build for MSVC, and Romacs on Windows uses
the allocator it uses on Linux. jemalloc's C code is as published. On
Linux the changes give the same configure arguments and the same object
code, byte for byte.

**Tested on Windows for `x86_64-pc-windows-msvc` (MSVC 14.38) and
`aarch64-pc-windows-msvc` (MSVC 14.52).**  32-bit Windows has its target name
mended too, and nobody has tried it.

## Changes

All are in `romacs.patch`. Each is for MSVC alone, unless it says otherwise.

- `build.rs`: name `cl.exe` without its path, which has spaces that
  `configure` splits, and put its directory first on PATH.
- `build.rs`, `gnu_target`: map `i686-`, `x86_64-` and
  `aarch64-pc-windows-msvc` to `*-pc-mingw32`; `config.sub` refuses
  `*-pc-win32` and `*-pc-windows-msvc`. From tikv/jemallocator pull requests
  99 (roblabla) and 173 (han1548772930), extended to `aarch64`.
- `jemalloc/include/jemalloc/internal/atomic_msvc.h`: call
  `__dmb(_ARM64_BARRIER_SY)` directly on `_M_ARM64` instead of
  `MemoryBarrier()`. Windows SDK `winnt.h` defines `MemoryBarrier` as a
  `FORCEINLINE` function on ARM64 rather than a macro, so jemalloc's
  `private_namespace` symbol pass renames it to `_rjem_je_MemoryBarrier` after
  `winnt.h` defines it, failing links with `LNK2001`.
- `build.rs`: link `jemalloc_s.lib`, what jemalloc calls the static
  library there; and pass `--prefix` with forward slashes, on every
  system, as the shell drops the others. Both as upstream's 0.8.0 does
  (pull request 207, bfb93935e063).
- `build.rs`: build with `retain:true` for 64 bits. jemalloc means that
  as the default on 64-bit Windows, as on Linux, but its `configure` tests
  for 64 bits in a way that never holds for MSVC. Without it a free extent
  can serve only its exact size again.
- `src/lib.rs`: C's `bool` is Rust's `bool`. The crate took it for an
  `int`, which holds only before Visual Studio 2013. It matters to extent
  hooks.
- `build.rs`, on every system: refuse `JEMALLOC_SYS_RUN_JEMALLOC_TESTS`,
  as the tests are not here.

## Making this directory again

In an empty directory, with `V` the path of this one. It stops at the
first step that fails, the checksum and the patch among them:

```sh
(set -eu
curl -fsSL -o crate "https://static.crates.io/crates/tikv-jemalloc-sys/0.7.1%2B5.3.1-0-g81034ce1f1373e37dc865038e1bc8eeecf559ce8/download"
echo "1a2825c78386b4ae0314074867860ba9577875de945f05992c38815cbec327f0  crate" | sha256sum -c -
mkdir made
tar -xzf crate -C made --strip-components=1
cd made
patch -p1 < "$V/romacs.patch"
rm -rf tests .gitignore .cargo_vcs_info.json Cargo.lock Cargo.toml.orig update_jemalloc.md
(cd jemalloc; rm -rf .[a-z]* msvc scripts m4 doc_internal autogen.sh configure.ac run_tests.sh ChangeLog INSTALL.md README TUNING.md)
find jemalloc/test jemalloc/doc -type f ! -name '*.in' -delete
find . -type d -empty -delete
sed -i '/^\[\[test\]\]$/,/^$/d' Cargo.toml
cp "$V/ROMACS.md" "$V/romacs.patch" "$V/.gitattributes" .
diff -r . "$V"
echo same)
```

That leaves out jemalloc's tests, documents, Visual Studio projects and
maintenance scripts, and the crate's own tests with their `[[test]]`
tables: the build uses none of them. The templates (`*.in`) stay, as
`configure` insists on them.

- **Modes.** The files executable in the archive are so in Git:
  `configure/configure`, `config.guess`, `config.sub` and `install-sh` in
  `jemalloc/build-aux/`, every `*.sh` under `jemalloc/include/`, and
  `jemalloc/src/ticker.py`. On Windows, `git add --chmod=+x` says so.
- **Line ends.** `.gitattributes` keeps Git from converting them.

For a new version: change the version and the checksum, bring the patch
over, drop from it what upstream has mended, and compare Linux's object
code as above.

## Building on Windows

`sh` and `mingw32-make` must be on PATH, as MSYS2 installs them, behind
MSVC's own tools. jemalloc refuses a build directory with a space in its
path, on every system.

## jemalloc's own tests

They are not here, and asking this copy for them is an error. Run them
from the published crate, unpacked outside any Cargo workspace, on Linux:

```sh
JEMALLOC_SYS_RUN_JEMALLOC_TESTS=1 cargo build --features stats -vv
```

in a directory never built before: the published crate does not tell Cargo
of the variable, so a second build reports success and runs nothing. It
needs about 2.2 GB. Leave the default features on: without them
jemalloc's `hpa_background_thread` fails, as it wants the background
threads they bring. Nobody has run these tests under MSVC.

## When to drop it

When a published release builds for MSVC with the first five changes
settled. 0.8.0 does not: it still has the first two.
