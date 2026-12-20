# Building and Porting Romacs on Windows on ARM64

This document records the Windows ARM64 (`aarch64-pc-windows-msvc`) risk audit,
the fixes applied to build and run Romacs natively on Windows 11 ARM64, and a
reproducible step-by-step build and verification guide for contributors.

## Branch and repository layout note

The `windows/arm64-bringup` branch carries the Windows ARM64 port merged with
upstream Romacs v0.3.0 (`aeef847ce`) on top of `windows/gui-bringup` (from
`https://github.com/fatfingererr/romacs-windows`); `windows/master` tracks
upstream Linux Romacs plus the Windows README and benchmark harness.

If your fork only copied the default branch (`windows/master`), fetch
`windows/gui-bringup` from upstream and branch from it.  Always configure Git
with `core.autocrlf=false` so files are checked out with LF line endings.

---

## Risk Audit: Porting Romacs to Windows on ARM64

### 1. Confirmed ARM64 and Windows fixes on this branch

| Area | File | Risk / Root Cause | Fix & Status |
|---|---|---|---|
| jemalloc target triple | `crates/vendor/tikv-jemalloc-sys/build.rs` (`gnu_target`) | `gnu_target()` mapped `i686-` and `x86_64-pc-windows-msvc` to `*-pc-mingw32`, but omitted `aarch64-pc-windows-msvc`. `jemalloc/configure` fell through to `abi="elf"` and failed with `configure: error: pthread.h is missing`. | Added `"aarch64-pc-windows-msvc" => "aarch64-pc-mingw32"` (and updated `crates/vendor/tikv-jemalloc-sys/romacs.patch` and `crates/vendor/tikv-jemalloc-sys/ROMACS.md`). **Fixed & verified.** |
| jemalloc ARM64 `MemoryBarrier` namespace collision | `crates/vendor/tikv-jemalloc-sys/jemalloc/include/jemalloc/internal/atomic_msvc.h` | On x64 (`__faststorefence`) and ARM32 (`__dmb(...)`), Windows SDK `winnt.h` defines `MemoryBarrier` as a macro. On ARM64, `winnt.h` defines `MemoryBarrier` as a `FORCEINLINE` C function. Jemalloc's `private_namespace` symbol pass saw `MemoryBarrier` in `.sym.obj` files and emitted `#define MemoryBarrier _rjem_je_MemoryBarrier` after `winnt.h` had already defined `MemoryBarrier`, causing `LNK2001: unresolved external symbol _rjem_je_MemoryBarrier` across every jemalloc object file. | Call `__dmb(_ARM64_BARRIER_SY)` directly under `#if defined(_M_ARM64)` (identical to `winnt.h`'s body, and an intrinsic that never emits a symbol). Updated `crates/vendor/tikv-jemalloc-sys/romacs.patch` and `crates/vendor/tikv-jemalloc-sys/ROMACS.md`. **Fixed & verified.** |
| Hardcoded x86_64 `system-configuration` | `crates/romacs-vm/src/forwarded/specials.rs` (`HOST_CONFIGURATION`) | `if cfg!(windows) { "x86_64-pc-windows-msvc" }` reported `x86_64-pc-windows-msvc` on ARM64 Windows, causing Lisp (`system-configuration`, `url-privacy.el`, etc.) to misidentify the architecture. | Added `cfg!(all(windows, target_arch = "aarch64"))` arm returning `"aarch64-pc-windows-msvc"`. **Fixed & verified.** |
| Eager startup allocations in `Vm::new()` | `crates/romacs-vm/src/vm_init.rs`, `crates/romacs-vm/src/forwarded/initialize.rs` | `exec-suffixes`, `shell-file-name`, and `shell-command-switch` were allocated eagerly during `Vm::new()` on Windows, breaking the zero-allocation startup invariant and causing 39 GC/startup/char-table/window/world test failures. | Initialized lazily on Windows, restoring zero-allocation `Vm::new()`. **Fixed & verified.** |
| SQLite extension path allowlist | `crates/romacs-vm/src/prim/leaf/sqlite.rs` (`extension_allowed`) | `extension_allowed` only split module paths on `'/'`, rejecting Windows `\` paths. | Split on `['/', '\\']` on Windows (fixes both SQLite extension cancellation/quit tests). **Fixed & verified.** |
| `tools/test-ert` Windows compatibility | `tools/test-ert` | Runner relied on POSIX paths, `reaper.py`/`start_new_session`, `os.getuid`, and `signal.SIGHUP`. | Ported to Windows using POSIX-formatted paths, UTF-8 I/O, `TEMP`/`TMP`, direct `Popen`, and backslash-safe logs without `getuid`/`SIGHUP`. **Fixed & verified.** |
| Warning-free build and lint baseline | Workspace crates on `aarch64-pc-windows-msvc` | Post-merge Windows code paths carried compiler, default Clippy, and `clippy::pedantic` warnings. | Cleared all crate warnings across `cargo check`, `cargo clippy`, `cargo clippy -- -W clippy::pedantic`, and `cargo test -p romacs-vm --lib --no-run` (only the external `tikv-jemalloc-sys` build-script notice remains). **Fixed & verified.** |
| `user-uid` / Windows SID callers | `lisp/org/org-macs.el`, `lisp/packages/gnosis/gnosis-scheduler.el`, `lisp/packages/gnosis/gnosis-db.el`, `lisp/session/server.el`, `lisp/session/restart/romacs-checkpoint-write.el`, `lisp/services/romacs-service-core.el`, `lisp/services/romacs-service-socket.el`, `lisp/agents/romacs-mcp.el`, `lisp/agents/session/romacs-agent-relay.el`, `lisp/terminal/eshell/`, `lisp/mail/message.el` | Windows has no numeric uid/gid (`user-uid` errors and `file-attribute-user-id` returns a SID string), breaking `org-id-uuid` / `org-persist` hooks, Gnosis IDs, checkpoint/server/socket ownership checks, Eshell, and mail IDs. | Switched to `romacs-user-id`, `equal` (instead of `eql`/`=`), `%s` formatting, and Windows-safe root guards (eliminated 1,892 `user-uid` errors, all 43 SID `number-or-marker-p` errors, and all 171 `org-persist` `kill-emacs-hook` errors). **Fixed & verified.** |
| Process encoding fallback | `lisp/vm/process-creation.el` (`romacs--complement-process-encoding-system`) | Fallback branch `i=2` called `(car (coding-system-priority-list t))`, which returns a symbol (e.g. `utf-8`) instead of a list. Masked on Linux; exposed on Windows by `lisp/w32-fns.el` setting `default-process-coding-system` to `(undecided-dos . undecided-unix)`. | Removed the erroneous `car` and added regression test in `test/romacs/lisp/subprocess-tests.el` (eliminated all 53 `wrong-type-argument: listp utf-8` errors and the `vc-review-tests.el` incomplete run). **Fixed & verified.** |
| SQLite / `owner.lock` teardown (`8fa744b02`) | Windows file-lock teardown before `delete-directory` | Open `owner.lock` and SQLite handles blocked directory removal on Windows with sharing violations. | Released `owner.lock` and SQLite handles before `delete-directory` (cut open-handle delete sharing violations from 131 down to 8). **Fixed & verified.** |
| Workspace-mode `event-modifiers` and `zerop` (`f7f9dd745`) | Workspace-mode Lisp startup / primitives | `event-modifiers` was not loaded and `zerop` failed on undefined values in workspace mode. | Loaded `event-modifiers` and fixed `zerop` with undefined values in workspace mode. **Fixed & verified.** |
| Remaining `wrong-type-argument` failures (`e9de68a47`) | Windows Lisp/VM callers | Residual actionable `wrong-type-argument` failures surfaced across the Windows ERT suite. | Fixed remaining actionable `wrong-type-argument` failures. **Fixed & verified.** |
| `eventfd`, worker jobs, and parked file I/O (`deb56add1`) | `crates/romacs-vm/src/{document_host.rs,host/proc_windows/registry.rs,host/process.rs,owner_turn.rs,prim/leaf/fileio.rs,worker_jobs.rs}` | `host::eventfd()`, `worker_jobs::Pool::start`, `owner_turn::Waiters` wake-on-write, and `Leaf::can_park_file_io` were unavailable on Windows. | Implemented native Windows `eventfd`, worker jobs, wake-on-write, and parked file I/O; fixed both `prim::leaf::agent_log::tests::*` tests and eliminated all `Worker jobs` ERT errors. **Fixed & verified.** |
| Native TCP and `AF_UNIX` stream sockets (`3fff5befd`) | `crates/romacs-vm/src/{host/proc_windows/socket.rs,host/error.rs,prim/leaf/process/make_windows.rs,subprocess/windows.rs,tls.rs}` | `make-network-process` lacked Windows TCP (IPv4/IPv6), `:nowait`, and `AF_UNIX` stream sockets. | Implemented Winsock + `WSAEventSelect` stream sockets integrated into `proc_windows::registry`; eliminated all 119 `Network connections` ERT errors. **Fixed & verified.** |
| `romacs-mcp` / `romacs-agent-host` `AF_UNIX` & `(:family local)` (`c719e585c`, T-AGENT-2) | `crates/romacs-mcp/src/{lib.rs,local_socket.rs,local_socket_windows.rs,host_windows.rs,main.rs,relay.rs,reconnect.rs}`, `crates/romacs-vm/src/{host/identity_windows.rs,host/fs_windows.rs,host/proc_windows/socket.rs}`, `lisp/vm/subprocess.el`, `lisp/session/server.el`, `lisp/agents/` | `romacs-mcp.exe` rejected Windows, `romacs-agent-host.exe` only supported `--stdio`, Windows `AF_UNIX` reparse points failed `canonicalize`/`access`/`file-attributes`, `shutdown(SD_BOTH)` does not wake blocked `recv()` on `afunix.sys`, and unprivileged Windows cannot create symlinks for relay routes. | Added shared `romacs_mcp::local_socket` Winsock `AF_UNIX` layer (with `FIONBIO` + `WSAPoll` 25 ms shutdown wake and `romacs-route` pointer resolution), dual `--socket`/`--stdio` host transport, `IO_REPARSE_TAG_AF_UNIX` (`FileKind::Socket` `'s'`) and `ERROR_CANT_ACCESS_FILE` fallback in `romacs-vm`, advertised `(:family local)`, and added Windows detached launch and `romacs-route` pointer fallback in Lisp (unblocked `romacs-agent-notes-host-tests.el` 5/5 and 19 additional ERT files; 0 regressions). **Fixed & verified.** |
| `list-system-processes`, `process-attributes`, and `signal-process` (`96dc63f95`) | `crates/romacs-vm/src/{host/proc_table_windows.rs,host/proc_windows/children.rs,host/identity_rules.rs,host.rs,prims/system_process.rs,prims/time.rs,subprocess/windows.rs}`, `tools/test-ert` | `list-system-processes` and `process-attributes` returned `"The system's processes are not available on Windows yet"` (47 ERT failures and `romacs-agent-cold-start-tests.el` timeout), `signal-process` lacked probe `0` and external `TERM`/`KILL` for detached supervisors/grandchildren, and `tools/test-ert` aborted with `WinError 32` when a test child held a temp dir open. | Implemented `ToolHelp` snapshot + `GetProcessId` masking guard + `GetProcessTimes`/`GetProcessMemoryInfo`/`GlobalMemoryStatusEx`/`OpenProcessToken`/`NtQueryInformationProcess(ProcessCommandLineInformation)` in `proc_table_windows.rs`, enabled `signal-process` `0` and external `TerminateProcess`, and set `ignore_cleanup_errors=(os.name == 'nt')` in `tools/test-ert` (eliminated all 47 `"The system's processes are not available"` errors and all ERT timeouts; +51 passed, −30 failed, 0 regressions). **Fixed & verified.** |
| Windows read-only file predicates, `file-name-case-insensitive-p`, and `romacs-mail` SQLite handle release | `crates/romacs-vm/src/prims/{filename.rs,savejourney.rs,filesave.rs,file_accessible_directory.rs}`, `lisp/mail/{romacs-mail.el,romacs-mail-search.el}` | `host_path` signaled `Invalid file name` on unrepresentable names (such as `" *temp*"`, `\n`, `"`, `:`, `//./`) inside read-only predicates and `file-name-case-insensitive-p` (breaking `abbreviate-file-name` / `org-map-entries` across Org and Gnosis, 26 ERT failures) and ran before `find-file-name-handler` in several primitives; `romacs-mail--teardown` leaked open `index.sqlite` handles when disconnected or dropped while a `romacs-mail-search-mode` buffer was alive (8 Windows sharing-violation failures). | Added `host_path_opt` (keeping `host_path` strict for mutating/open/create paths), moved handler dispatch ahead of path conversion, added ancestor-directory fallback in `file-name-case-insensitive-p`, and tracked deferred `romacs-mail` SQLite handles in `romacs-mail--detached-dbs` released on explicit disconnect or via `kill-buffer-hook` in `romacs-mail-search-mode` (cut `Invalid file name` to 3 write/create tests, eliminated all 8 `index.sqlite` sharing violations, flipped 11 ERT files to `PASS`, +31 passed / −31 failed, 0 regressions). **Fixed & verified.** |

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

- **Native stack pointer & stack growth (`crates/romacs-vm/src/eval_depth.rs`, `stacker`/`psm`):**
  `crates/romacs-vm/src/eval_depth.rs` already implements `aarch64` inline
  assembly (`mov {}, sp`).  `psm v0.1.32` and `stacker v0.1.25` compile, link,
  and pass **25/25** tests in `cargo test -p romacs-vm --test eval_depth`
  (including `native_stack_probe`, `t2_native_dispatch_is_bounded_without_lto`,
  `long_loop_polls_never_abort_on_a_small_stack`,
  `eval_in_a_loop_runs_in_constant_native_stack`, and
  `a_file_of_20000_forms_loads_and_evaluates_as_a_buffer` after fixing the
  Windows backslash-escaping bug in `crates/romacs-vm/tests/eval_depth.rs`).
- **Threaded dispatch (`crates/romacs-vm/src/threaded.rs`, `crates/romacs-vm/src/threaded/`):**
  The 64-byte handler fetch-alignment `global_asm!` / `link_section` block and
  machine-code dispatch tests are gated to
  `all(target_os = "linux", target_arch = "x86_64")`.  In release builds on
  ARM64 Windows, 700,000-iteration loops (`gethash`, `puthash`, `format`,
  `string-match`, `intern`) and a 1,000,000-iteration hash loop all completed
  without native stack overflow.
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
  worker VMs (`isolate-spawn`), `romacs-keeper`, `romacs--inspect-listen`
  (debug inspect endpoint), `romacs-browser` (`build.rs` and
  `tests/layout.rs` hardcode `x86_64_unknown_linux_gnu.rs` CEF bindings;
  `tools/cef/*` are x86_64 Linux-only), `romacs-documents` (MuPDF gated off on
  Windows), `romacs-mail` (depends on `rustix` process/thread features), and
  `romacs-remote` transports.
- **Test & tool caveats on Windows:**
  - `cargo test --locked -p romacs-vm --lib --target aarch64-pc-windows-msvc -- --test-threads=4`
    compiles with **0 crate warnings** and passes **2,069 / 2,093**
    (**2,069 passed, 14 failed, 10 ignored**).  The 14 remaining failures are:
    - 4 GNU oracle tests requiring `ROMACS_GNU_ORACLE` / `ROMACS_GNU_SOURCE` /
      `romacs-keymap-env.sh` (`c_specials_cite_their_defvar_and_are_localizable`,
      `map_keymap_real_autoload_top_and_embedded`, `invisible_gnu_oracle`,
      `key_description_gnu_oracle`).
    - 4 Tree-sitter external C grammar tests expecting `libtree-sitter-c.so`
      (`treesit::query_memo::*` ×2, `tree_sitter_parse_and_query_quit`,
      `tree_sitter_visible_retry_keeps_the_callers_stop`).
    - 6 Windows-unavailable subsystem tests: `profiler::profiler_tests::*` ×4,
      `inspect::tests::a_stopped_listener_writes_nothing_after` ×1, and
      `compiled_lisp::compiled_lisp_tests::a_compile_that_failed_still_gives_its_record`
      ×1 (`host::command()` in `crates/romacs-vm/src/host/process.rs`
      intentionally returns unavailable until child process-group/session
      termination is implemented on Windows).  Both
      `prim::leaf::agent_log::tests::*` failures are now fixed.
  - `cargo test --locked -p romacs-mcp --lib --bin romacs-agent-host --bin romacs-mcp --test server_socket --target aarch64-pc-windows-msvc`
    passes **85/85** (33 `romacs-agent-host`, 51 `romacs-mcp`, 1
    `server_socket`).  `tests/transport.rs` still fails on Windows because it
    invokes `python3` (the Microsoft Store alias).
  - `tools/test-ert` now runs natively on Windows.  Across the full 591-suite
    run (`--jobs 8 --timeout 120`), **458/591 files pass** (**8,992 passed,
    525 failed, 164 skipped, 0 timeouts, 0 incomplete** in 398.3s — **92.9%**
    pass rate; up from 393/591 & 8,383 at `e36c8aae3`, 426/591 & 8,760 at
    `3fff5befd`, 448/591 & 8,910 with 2 timeouts at `c719e585c`, and 447/591 &
    8,961 at `96dc63f95`).
    Remaining failure buckets: 145 `ert-test-failed` mismatches, 120 symlink
    privilege errors (`Making symbolic link`), 75 Windows ACL `chmod` errors,
    44 `No browser service in this session`, 32 document-host unavailable
    errors, 22 missing POSIX CLI/path errors (`cat`, `ls`, `sh`, `/var/tmp`,
    etc.), 12 `isolate-refused` (worker VMs unavailable), 10 missing keeper
    executable errors, 6 remaining Windows-unavailable host APIs (`Remote
    connections` / `Signal sigusr1`), 6 `wrong-type-argument` errors, and 3
    `Invalid file name` write/create errors (0 open-handle delete sharing
    violations, 0 `Worker jobs`, 0 `Network connections`, and 0 `The system's
    processes are not available` errors).
  - `cargo test -p romacs-font --lib` requires `HOME` or
    `ROMACS_TEST_FONTS_DIR` populated via `tools/fetch-test-fixtures` (22
    fixture tests panic without it), and `otf_cache_tests::replacement_in_place_changes_and_failures_do_not_pin_stale_metadata`
    fails on NTFS when a file is replaced in-place within the same timestamp
    granularity.
  - `tools/test-elisp`, `tools/test-ert`, `tools/romacs-lint`,
    `tools/lib/agents_md.py check`, and `tools/tests/test_windows_paths.py`
    work natively on Windows ARM64.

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
- `romacs-agent-host.exe` (agent supervisor over `AF_UNIX` and stdio)
- `romacs-mcp.exe` (stdio-to-`AF_UNIX` MCP relay)

### 5. Verify the build

```powershell
$exe = 'target\aarch64-pc-windows-msvc\release\romacs-vm-gui.exe'

# 1. Confirm native ARM64 PE image and no MSYS2 DLLs:
dumpbin /headers $exe | Select-String "machine" | Select-Object -First 1
dumpbin /dependents $exe

# 2. Check and pedantic Clippy (0 crate warnings):
cargo clippy --locked -p romacs-vm-gui -p romacs-mcp --target aarch64-pc-windows-msvc -- -W clippy::pedantic

# 3. Batch smoke check:
& $exe -Q --batch --eval '(princ system-configuration)'

# 4. Romacs's Elisp test suite (53 tests) and ERT runner:
python tools/test-elisp --binary $exe
python tools/test-ert --binary $exe --file test/romacs/lisp/backtrace-definition-links-tests.el
python tools/test-ert --binary $exe --jobs 8 --timeout 120

# 5. Portable Rust unit tests:
cargo test --locked -p romacs-allocator --target aarch64-pc-windows-msvc
cargo test --locked -p romacs-core --lib --target aarch64-pc-windows-msvc
cargo test --locked -p romacs-model --lib --target aarch64-pc-windows-msvc
cargo test --locked -p romacs-regex --lib --target aarch64-pc-windows-msvc
cargo test --locked -p romacs-store --lib --target aarch64-pc-windows-msvc

# 6. VM & MCP tests:
cargo test --locked -p romacs-vm --test eval_depth --target aarch64-pc-windows-msvc
cargo test --locked -p romacs-vm --lib --target aarch64-pc-windows-msvc -- --test-threads=4
cargo test --locked -p romacs-mcp --lib --bin romacs-agent-host --bin romacs-mcp --test server_socket --target aarch64-pc-windows-msvc

# 7. Launch the native GUI (with GNU loadup):
& $exe --loadup
```

---

## Verified Results (Reference Machine — Romacs v0.3.0)

Measured on Windows 11 Enterprise Build 28000 (Qualcomm ARMv8, Adreno X2-90
Vulkan 1.4.351), Visual Studio 18 (`MSVC 14.52.37025`, Windows SDK
`10.0.26100.0`), Rust `1.96.1-aarch64-pc-windows-msvc`:

- **Release build (`--release --locked -p romacs-vm-gui -p romacs-mcp`):**
  `romacs-vm-gui.exe` (62.7 MB), `romacs-agent-host.exe` (770 KB),
  `romacs-mcp.exe` (810 KB) — all `AA64` with only standard Windows and UCRT
  DLL dependencies.
- **Compiler & Clippy hygiene:**
  0 crate warnings across `cargo check`, `cargo clippy`,
  `cargo clippy -- -W clippy::pedantic`, and
  `cargo test -p romacs-vm --lib --no-run` (all with
  `--locked --target aarch64-pc-windows-msvc`; only the external
  `tikv-jemalloc-sys` build-script notice remains).
- **Batch & runtime probes (`v0.3.0`):**
  - `-Q --batch` and `--loadup --batch`: `system-type=windows-nt`,
    `system-configuration="aarch64-pc-windows-msvc"`, `directory-files`,
    bundled Tree-sitter C parser, bundled SQLite, `call-process`,
    `foreign-call` (`libffi`), and 700k-iteration loops all passed.
- **Live GUI + Vulkan probe (`v0.3.0`):**
  opened `winit` window on `Qualcomm(R) Adreno(TM) X2-90 GPU` (Vulkan), painted
  the loading frame, completed 134/134 loadup sites, and reached ready in
  2.5s.
- **Automated tests:**
  - `tools/test-elisp`: 53/53 passed
  - `tools/test-ert` (full 591 suites, `--jobs 8 --timeout 120`): **458/591
    files passed**; **8,992 passed, 525 failed, 164 skipped, 0 timeouts,
    0 incomplete** in 398.3s (**92.9%** pass rate; up from 269/591 files and
    6,372 passed before `romacs-user-id`, 393/591 and 8,383 passed at
    `e36c8aae3`, 426/591 and 8,760 passed at `3fff5befd`, 448/591 and 8,910
    with 2 timeouts at `c719e585c`, and 447/591 and 8,961 passed at
    `96dc63f95`)
  - `romacs-vm --test eval_depth`: 25/25 passed
  - `romacs-vm --lib -- --test-threads=4`: 2,069 passed, 14 failed, 10 ignored
    (plus new `savejourney::windows_invalid_name_tests` passing 1/1)
  - `romacs-mcp --lib --bin romacs-agent-host --bin romacs-mcp --test server_socket`:
    85/85 passed (33 `romacs-agent-host`, 51 `romacs-mcp`, 1 `server_socket`)
  - Portable Rust unit tests (365/365): `romacs-allocator` (2/2),
    `romacs-core --lib` (66/66), `romacs-model --lib` (9/9),
    `romacs-regex --lib` (167/167), `romacs-store --lib` (121/121)
  - `tools/lib/agents_md.py check` and `tools/tests/test_windows_paths.py`
    (4/4): passed
