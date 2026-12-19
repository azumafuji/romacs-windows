# Building and Porting Romacs on Windows on ARM64

This document records the Windows ARM64 (`aarch64-pc-windows-msvc`) risk audit,
the fixes applied to build and run Romacs natively on Windows 11 ARM64, and a
reproducible step-by-step build and verification guide for contributors.

## Branch and repository layout note

The Windows port currently lives on `windows/gui-bringup` (on
`https://github.com/fatfingererr/romacs-windows`); `windows/master` tracks
upstream Linux Romacs plus the Windows README and benchmark harness.

If your fork only copied the default branch (`windows/master`), fetch
`windows/gui-bringup` from upstream and branch from it.  Always configure Git
with `core.autocrlf=false` so files are checked out with LF line endings.

---

## Risk Audit: Porting Romacs to Windows on ARM64

### 1. Confirmed ARM64-specific blockers (fixed on this branch)

| Area | File | Risk / Root Cause | Fix & Status |
|---|---|---|---|
| jemalloc target triple | `crates/vendor/tikv-jemalloc-sys/build.rs` (`gnu_target`) | `gnu_target()` mapped `i686-` and `x86_64-pc-windows-msvc` to `*-pc-mingw32`, but omitted `aarch64-pc-windows-msvc`. `jemalloc/configure` fell through to `abi="elf"` and failed with `configure: error: pthread.h is missing`. | Added `"aarch64-pc-windows-msvc" => "aarch64-pc-mingw32"` (and updated `romacs.patch` and `ROMACS.md`). **Fixed & verified.** |
| jemalloc ARM64 `MemoryBarrier` namespace collision | `crates/vendor/tikv-jemalloc-sys/jemalloc/include/jemalloc/internal/atomic_msvc.h` | On x64 (`__faststorefence`) and ARM32 (`__dmb(...)`), Windows SDK `winnt.h` defines `MemoryBarrier` as a macro. On ARM64, `winnt.h` defines `MemoryBarrier` as a `FORCEINLINE` C function. Jemalloc's `private_namespace` symbol pass saw `MemoryBarrier` in `.sym.obj` files and emitted `#define MemoryBarrier _rjem_je_MemoryBarrier` after `winnt.h` had already defined `MemoryBarrier`, causing `LNK2001: unresolved external symbol _rjem_je_MemoryBarrier` across every jemalloc object file. | Call `__dmb(_ARM64_BARRIER_SY)` directly under `#if defined(_M_ARM64)` (identical to `winnt.h`'s body, and an intrinsic that never emits a symbol). Updated `romacs.patch` and `ROMACS.md`. **Fixed & verified.** |
| Hardcoded x86_64 `system-configuration` | `crates/romacs-vm/src/forwarded.rs` (`HOST_CONFIGURATION`) | `if cfg!(windows) { "x86_64-pc-windows-msvc" }` reported `x86_64-pc-windows-msvc` on ARM64 Windows, causing Lisp (`system-configuration`, `url-privacy.el`, etc.) to misidentify the architecture. | Added `cfg!(all(windows, target_arch = "aarch64"))` arm returning `"aarch64-pc-windows-msvc"`. **Fixed & verified.** |

### 2. Windows ARM64 build-environment and toolchain risks

1. **`ring v0.17.14` requires `clang` + loaded MSVC `INCLUDE`/`LIB` on ARM64:**
   Unlike `x86_64-pc-windows-msvc`, `ring`'s build script invokes
   `clang --target=aarch64-pc-windows-msvc` to compile its ARM64 C/assembly
   sources.  Running `cargo` from a plain PowerShell without loading
   `vcvarsarm64.bat` fails in `ring` with `fatal error: 'assert.h' file not
   found` because `INCLUDE` is unset.  Both `clang.exe` (from Visual Studio's
   LLVM/Clang ARM64 component or MSYS2 `clangarm64`) and a loaded `vcvarsarm64`
   environment are required.
2. **MSYS2 `clangarm64` `pkg-config` / `libkernel32.a` link collision:**
   `freetype-sys` uses `pkg-config`.  If `PKG_CONFIG_LIBDIR` is unset, MSYS2's
   `C:\msys64\clangarm64\bin\pkg-config.exe` resolves its own
   `/clangarm64/lib/pkgconfig/freetype2.pc`, emitting
   `-LC:/msys64/clangarm64/lib`.  `link.exe` then resolves Windows system
   libraries (`kernel32`, `advapi32`, `ntdll`, `bcrypt`) against MinGW's
   `libkernel32.a` instead of the Windows SDK's `kernel32.lib`, failing with
   `LNK2005: _InterlockedIncrement already defined in libkernel32.a`.
   **Mitigation:** always build FreeType as a static MSVC ARM64 library
   (`freetype.lib`) and set `PKG_CONFIG_LIBDIR` to that prefix's
   `lib\pkgconfig` directory (never MSYS2's).  This also keeps the shipped
   binaries completely free of MSYS2 runtime DLLs.
3. **`PATH` ordering and `cmd /c` parse-time expansion trap:**
   MSYS2's `C:\msys64\usr\bin\link.exe` shadows MSVC's `link.exe` if placed
   ahead of MSVC on `PATH`, failing proc-macro and build-script links with
   `/usr/bin/link: extra operand`.  Always load `vcvarsarm64.bat` first and
   append MSYS2 directories at the **end** of `PATH`.  Do not chain
   `vcvarsarm64.bat && set PATH=%PATH%;...` in `cmd /c`, because `cmd.exe`
   expands `%PATH%` before `vcvarsarm64.bat` executes and clobbers MSVC's
   `PATH` entries.
4. **PGO + fat LTO rustc ICE on `aarch64-pc-windows-msvc`:**
   `Cargo.toml` documents that fat LTO combined with `-Cprofile-generate`
   crashes `rustc` on `aarch64-pc-windows-msvc` (in `yoke`), which is why
   `[profile.release-pgo-gen]` disables LTO.  Standard `--release` (`lto = true`,
   `codegen-units = 1`, without `-Cprofile-generate`) compiles and links
   cleanly.
5. **jemalloc `CPU_SPINWAIT` is a no-op under ARM64 MSVC:**
   In `crates/vendor/tikv-jemalloc-sys/configure/configure`, the `aarch64|arm*`
   branch sets `HAVE_CPU_SPINWAIT=1` and tests GCC inline assembly
   (`__asm__ volatile("isb")`), which `cl.exe` rejects.  `CPU_SPINWAIT` is
   therefore left empty (`spin_cpu_spinwait()` compiles to an empty statement).
   This compiles and passes jemalloc's allocator tests cleanly, though under
   heavy lock contention switching it to MSVC's `__isb(_ARM64_BARRIER_SY)` or
   `YieldProcessor()` would be cleaner.

### 3. Architecture-sensitive subsystems audited and verified on ARM64

- **Native stack pointer & stack growth (`eval_depth.rs`, `stacker`/`psm`):**
  `crates/romacs-vm/src/eval_depth.rs` already implements `aarch64` inline
  assembly (`mov {}, sp`).  `psm v0.1.32` and `stacker v0.1.25` compile, link,
  and pass 24/25 tests in `cargo test -p romacs-vm --test eval_depth`
  (including `native_stack_probe`, `t2_native_dispatch_is_bounded_without_lto`,
  `long_loop_polls_never_abort_on_a_small_stack`, and
  `eval_in_a_loop_runs_in_constant_native_stack`).  The single failing test
  (`a_file_of_20000_forms_loads_and_evaluates_as_a_buffer`) is a Windows
  backslash-escaping bug in the test itself (`C:\Users\...` read as `\U`), not
  an ARM64 defect.
- **Threaded dispatch (`threaded.rs`, `threaded_audited.rs`):**
  The 64-byte handler fetch-alignment `global_asm!` / `link_section` block and
  machine-code dispatch tests are gated to
  `all(target_os = "linux", target_arch = "x86_64")`.  In release builds on
  ARM64 Windows, 700,000-iteration loops (`gethash`, `puthash`, `format`,
  `string-match`, `intern`) and a 1,000,000-iteration hash loop all completed
  without hitting the native stack overflow observed on x86_64 Windows in
  `doc/benchmarks-windows.md`.
- **Direct C FFI (`libffi-sys v4.2.3`, `crates/romacs-vm/src/foreign/native.rs`):**
  `foreign/native.rs` already recognizes ARM64 PE machine `0xaa64`.
  `foreign-call` works natively on `aarch64-pc-windows-msvc` across integer,
  pointer, `size_t`, and floating-point ABIs (`kernel32.dll!GetCurrentProcessId`,
  `abs`, `strlen`, `sin`, `cos`, `foreign-size`).
- **Native C/C++ bundled dependencies:**
  `tree-sitter`, all 15 `romacs-grammars` C/C++ parsers, and bundled
  `libsqlite3-sys` compile cleanly with MSVC ARM64 (`14.52`) and work at run
  time.
- **GPU display & fonts (`winit`, `wgpu`, `romacs-font`, `romacs-renderer-wgpu`):**
  On Windows 11 ARM64 with a Qualcomm Adreno X2-90 GPU (Vulkan 1.4.351),
  `romacs-vm-gui.exe` opens a native window, initializes Vulkan via `wgpu`,
  resolves Windows fonts through `windows_catalog.rs` and our static MSVC ARM64
  FreeType, renders and presents frames, and exits cleanly.

### 4. Windows-wide (x64 & ARM64) gaps and contributor tooling caveats

These are not ARM64-specific, but contributors on Windows ARM64 will encounter
them:

- **Unported subsystems:** world images / live snapshots (starts from source),
  worker VMs (`isolate-spawn`), `romacs-keeper` and `AF_UNIX` local sockets
  (persistent agent sessions, MCP relay), `romacs-browser` (`build.rs` and
  `tests/layout.rs` hardcode `x86_64_unknown_linux_gnu.rs` CEF bindings;
  `tools/cef/*` are x86_64 Linux-only), `romacs-documents` (MuPDF gated off on
  Windows), `romacs-mail` (depends on `rustix` process/thread features),
  `romacs-remote` transports, and `user-uid` (blocks Org fontification).
- **Test & tool caveats on Windows:**
  - `cargo test -p romacs-vm --lib` does not compile on Windows yet (~70 errors
    in Unix-only `#[cfg(test)]` modules such as `isolate.rs`, `inspect.rs`, and
    `quit_reach_tests.rs`).
  - `tools/test-ert` fails on Windows with `AttributeError: module 'signal' has
    no attribute 'SIGHUP'`.
  - `cargo test -p romacs-font --lib` requires `HOME` or
    `ROMACS_TEST_FONTS_DIR` populated via `tools/fetch-test-fixtures` (22
    fixture tests panic without it), and `otf_cache_tests::replacement_in_place_changes_and_failures_do_not_pin_stale_metadata`
    fails on NTFS when a file is replaced in-place within the same timestamp
    granularity.
  - `tools/test-elisp`, `tools/romacs-lint`, `tools/lib/agents_md.py check`,
    and `tools/tests/test_windows_paths.py` work natively on Windows ARM64.

---

## Step-by-Step Build Guide for Windows on ARM64

### Prerequisites

1. **Windows 11 on ARM64** with a Vulkan-capable GPU driver (verify with
   `vulkaninfo --summary`).
2. **Visual Studio 2022 or 2026 (18) Build Tools / IDE** with:
   - Desktop development with C++ (MSVC ARM64 build tools, e.g. `HostARM64\arm64`)
   - Windows 10/11 SDK (tested with `10.0.26100.0`)
   - C++ CMake tools for Windows (or MSYS2 `cmake` + `ninja`)
   - C++ Clang Compiler for Windows (ARM64) — or MSYS2 `clangarm64` `clang`
3. **`rustup` (ARM64 MSVC host):** automatically installs the pinned toolchain
   from `rust-toolchain.toml` (`1.96.1-aarch64-pc-windows-msvc`).
4. **MSYS2 in `C:\msys64`** (build-time only; zero MSYS2 DLLs are linked into
   the binaries) with `sh`, `mingw32-make`, and `pkg-config`:
   - `C:\msys64\usr\bin\sh.exe` (for jemalloc's `configure`)
   - `C:\msys64\clangarm64\bin\mingw32-make.exe` and `pkg-config.exe`
     (install via `pacman -S mingw-w64-clang-aarch64-make mingw-w64-clang-aarch64-pkgconf`
     in the MSYS2 CLANGARM64 shell; `clang` from `clangarm64` also satisfies
     `ring` if VS LLVM is not installed).
5. **Python 3** (`python` on `PATH`, for repo checks and `tools/test-elisp`).

### 1. Clone with LF line endings and check out the Windows port branch

```powershell
git clone -c core.autocrlf=false --branch windows/gui-bringup https://github.com/fatfingererr/romacs-windows
cd romacs-windows
```

If you already cloned a fork whose default branch was `windows/master` with
`core.autocrlf=true`, normalize line endings in the repo before building:

```powershell
git config --local core.autocrlf false
git remote add upstream https://github.com/fatfingererr/romacs-windows.git
git fetch upstream windows/gui-bringup
git checkout -b windows/arm64-bringup upstream/windows/gui-bringup
git rm --cached -r -q .
git reset --hard -q
```

### 2. Load the MSVC ARM64 environment in PowerShell

Run from **PowerShell** (not Git Bash).  Import `vcvarsarm64.bat` into the
current PowerShell session, then append MSYS2 at the **end** of `PATH`:

```powershell
$vcvars = 'C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvarsarm64.bat'
# (Adjust the path above if using VS 2022 or BuildTools.)

cmd /c "`"$vcvars`" >nul && set" | ForEach-Object {
    if ($_ -match '^([^=]+)=(.*)$') {
        [System.Environment]::SetEnvironmentVariable($matches[1], $matches[2], 'Process')
    }
}
$env:Path = "$env:Path;C:\msys64\clangarm64\bin;C:\msys64\usr\bin"

# Sanity-check tool precedence: MSVC cl.exe and link.exe MUST come first.
where.exe cl.exe
where.exe link.exe
where.exe clang.exe
where.exe sh.exe
where.exe mingw32-make.exe
where.exe pkg-config.exe
```

### 3. Build static FreeType with MSVC ARM64

Build FreeType 2.13.3 once into `target\deps\freetype-msvc-arm64` (gitignored)
so `freetype-sys` links a native ARM64 static `freetype.lib` with zero runtime
DLLs:

```powershell
$cmake = 'C:\Program Files\Microsoft Visual Studio\18\Community\Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe'
$ninja = 'C:\Program Files\Microsoft Visual Studio\18\Community\Common7\IDE\CommonExtensions\Microsoft\CMake\Ninja\ninja.exe'
if (-not (Test-Path $ninja)) { $ninja = 'C:\msys64\clangarm64\bin\ninja.exe' }

$base   = Join-Path (Get-Location) 'target\deps\freetype-build'
$prefix = Join-Path (Get-Location) 'target\deps\freetype-msvc-arm64'
New-Item -ItemType Directory -Force -Path $base | Out-Null

$tarball = Join-Path $base 'freetype-2.13.3.tar.gz'
if (-not (Test-Path $tarball)) {
    curl.exe -fsSL -o $tarball 'https://download.savannah.gnu.org/releases/freetype/freetype-2.13.3.tar.gz'
}
$src = Join-Path $base 'freetype-2.13.3'
if (-not (Test-Path $src)) {
    tar.exe -xzf $tarball -C $base
}

& $cmake -S $src -B (Join-Path $base 'build') -G Ninja `
    "-DCMAKE_MAKE_PROGRAM=$ninja" `
    -DCMAKE_BUILD_TYPE=Release `
    -DCMAKE_C_COMPILER=cl.exe `
    "-DCMAKE_INSTALL_PREFIX=$prefix" `
    -DBUILD_SHARED_LIBS=OFF `
    -DFT_DISABLE_ZLIB=ON `
    -DFT_DISABLE_BZIP2=ON `
    -DFT_DISABLE_PNG=ON `
    -DFT_DISABLE_HARFBUZZ=ON `
    -DFT_DISABLE_BROTLI=ON
& $cmake --build (Join-Path $base 'build') --parallel
& $cmake --install (Join-Path $base 'build')

# Confirm AA64 machine header:
dumpbin /headers "$prefix\lib\freetype.lib" | Select-String "machine" | Select-Object -First 1
```

### 4. Build Romacs for `aarch64-pc-windows-msvc`

Always point `PKG_CONFIG_LIBDIR` to the MSVC ARM64 FreeType prefix before
invoking Cargo:

```powershell
$env:PKG_CONFIG_LIBDIR    = Join-Path (Get-Location) 'target\deps\freetype-msvc-arm64\lib\pkgconfig'
$env:PKG_CONFIG_ALLOW_CROSS = '1'

# Fast development build:
cargo build --locked -p romacs-vm-gui -p romacs-mcp --target aarch64-pc-windows-msvc

# Release build (fat LTO, single codegen unit — ~8-10 min cold):
cargo build --release --locked -p romacs-vm-gui -p romacs-mcp --target aarch64-pc-windows-msvc
```

Produced binaries under `target\aarch64-pc-windows-msvc\release\`:
- `romacs-vm-gui.exe` (editor + `--batch`)
- `romacs-agent-host.exe` (child agent supervisor over stdio)
- `romacs-mcp.exe`

### 5. Verify the build

```powershell
$exe = 'target\aarch64-pc-windows-msvc\release\romacs-vm-gui.exe'

# 1. Confirm native ARM64 PE image and no MSYS2 DLLs:
dumpbin /headers $exe | Select-String "machine" | Select-Object -First 1
dumpbin /dependents $exe

# 2. Batch smoke check:
& $exe -Q --batch --eval '(princ system-configuration)'

# 3. Romacs's Elisp test suite (53 tests):
python tools/test-elisp --binary $exe

# 4. Portable Rust unit tests:
cargo test --locked -p romacs-allocator --target aarch64-pc-windows-msvc
cargo test --locked -p romacs-store --lib --target aarch64-pc-windows-msvc
cargo test --locked -p romacs-regex --lib --target aarch64-pc-windows-msvc
cargo test --locked -p romacs-core --lib --target aarch64-pc-windows-msvc

# 5. Launch the native GUI (with GNU loadup):
& $exe --loadup
```

---

## Verified Results (Reference Machine)

Measured on Windows 11 Enterprise Build 28000 (Qualcomm ARMv8, Adreno X2-90
Vulkan 1.4.351), Visual Studio 18 (`MSVC 14.52.37025`, Windows SDK
`10.0.26100.0`), Rust `1.96.1-aarch64-pc-windows-msvc`:

- **Release build (`--release --locked -p romacs-vm-gui -p romacs-mcp`):**
  succeeded in 8m 27s; `romacs-vm-gui.exe` (56.5 MB), `romacs-agent-host.exe`
  (643 KB), `romacs-mcp.exe` (109 KB) — all `AA64` with only standard Windows
  and UCRT DLL dependencies.
- **Batch & runtime probes (`release`):**
  - `-Q --batch`: 712 ms, `system-type=windows-nt`,
    `system-configuration="aarch64-pc-windows-msvc"`.
  - `--loadup --batch`: 686 ms (182 features), bundled Tree-sitter C parser,
    bundled SQLite, `call-process`, `foreign-call` (`libffi` across
    `GetCurrentProcessId`, `abs`, `strlen`, `sin`, `cos`), and 700k/1M-iteration
    loops all passed.
- **Live GUI + Vulkan probe (`release --loadup --trace-latency`):**
  opened `winit` window (35 ms), initialized Vulkan on
  `Qualcomm(R) Adreno(TM) X2-90 GPU` (336 ms), drew and presented first frame
  (466 ms, 5,756 glyphs via static MSVC ARM64 FreeType), reached `ready:true`,
  and exited cleanly via `kill-emacs`.
- **Automated tests:**
  - `tools/test-elisp`: 53/53 passed in 0.141s (`release`)
  - `romacs-allocator`: 2/2 passed
  - `romacs-store --lib`: 80/80 passed
  - `romacs-regex --lib`: 171/171 passed
  - `romacs-core --lib`: 20/20 passed
  - `romacs-vm --test eval_depth`: 24/25 passed (1 Windows path-escaping test bug)
  - `tools/lib/agents_md.py check` and `tools/tests/test_windows_paths.py`: passed
