#!/usr/bin/env python3
"""What a change can reach: Rust and Python tests, live harnesses and Lisp.

  python3 -B tools/lib/impact.py select [--root ROOT] [--base REV] [--landing] [PATH...]
  python3 -B tools/lib/impact.py plan   [--root ROOT] [--base REV] [--landing] [PATH...]
  python3 -B tools/lib/impact.py nonincremental-tests [--root ROOT]

The one map from changed paths to what must run, for the small gate, the
train's tier 1 and dev-check (they import `select`; the command prints its
answer as JSON for shell callers; `plan' prints it as one run a package,
`runs'). Without PATHs it reads the paths the
checkout changes since its merge-base with REV (default beta), uncommitted
ones too.

The rule, by path:
  standalone tools in PYTHON_ONLY
      their Python suites (the python field of select). The plan command
      reports Rust runs only.
  crates/P/src/**, crates/P/build.rs, crates/P/Cargo.toml
      every test of P and of each workspace package that depends on P,
      directly or not, dev-dependencies too (`cargo metadata`). Within a
      crate's sources a module reaches no less: any module can change what a
      test of another observes.
  crates/P/tests/FILE.rs
      that file's tests, in its own target or its folded one (test_modules.py).
  crates/P/tests/support/S.rs
      the test files that name S (`#[path]', `include!'), directly or through
      another support file; every test of P when none does.
  any other Rust file of a crate (a folded target's main.rs, an example)
      every test of the package and its dependents.
  any other file under a crate (fixtures, harness scripts)
      the Rust files that name it, and the harnesses that import it; when
      nothing names it, every test of its package.
  a tree outside the crates the tests read (lisp/, test/, etc/, ledger/,
  assets/)
      every test of each package whose sources name that tree, and of its
      dependents; runtime Lisp also goes to the Lisp tier (`lisp`).
  documentation (doc/, *.md, *.org outside ledger/), tools/tests/,
  standalone benchmark suites under crates/romacs-vm-gui/harness/{perfbench,bench,keypath}/
      nothing.
  anything else (the workspace's manifests, the toolchain, the test tools)
      everything.
The structural rules (STRUCTURAL) run when any Rust package or test file is
reached, and a crate's own rules (CRATE_RULES) when it changed. A test of
PATH_GATED runs only for its paths (or its own file), though its package is
selected: the answer leaves it (`leave`), unless everything runs. A change
that reaches romacs-vm-gui's binary or the runtime tree it reads calls for
every standard harness (HARNESSES); HARNESS_RULES add others for their paths.

For a landing (--landing), whole-package checks cover the changed
packages and tree readers only. Matching PATH_GATED tests also run when
their package is outside that selection. Harnesses follow HARNESS_RULES
and changes to the harness scripts or their imports. The post-landing suite
covers dependent packages and the standard harnesses. Unmapped paths still
return everything for the caller to handle.
"""
import argparse
import fnmatch
import functools
import json
import pathlib
import re
import subprocess
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from git_changes import changed  # noqa: E402
import test_modules  # noqa: E402

# The rules a change can break anywhere, which no path would select: what may
# run Lisp, what may hold a value across it, what each primitive declares,
# which derived files match. A few minutes at worst, of which
# compile_boundaries, the compile-fail fixtures of the rooting rules, is most.
STRUCTURAL = ('romacs-vm::reentry_sites', 'romacs-vm::compile_boundaries', 'romacs-vm::rooting_brand_rules',
              'romacs-vm::no_remote_references', 'romacs-vm::heap_boundary', 'romacs-vm::oclosure_boundary',
              'romacs-vm::gc_threads_forbidden', 'romacs-vm::primitive_registry', 'romacs-vm::production_registry',
              'romacs-vm::host_boundary_lint', 'romacs-vm::fault_lazy_lint', 'romacs-vm::primitive_gc_boundary',
              'romacs-vm::quit_polls')

# The structural rules whose compile-fail fixtures run the compiler: minutes
# when their inputs changed, where the rest take seconds once the test target
# is built. tools/dev-check leaves them to tools/gate.
SLOW_RULES = ('romacs-vm::compile_boundaries', 'romacs-vm::primitive_gc_boundary')

NONINCREMENTAL_TESTS = 'tools/lib/nonincremental_tests.txt'


def nonincremental_tests(root):
    """Read the exact Nextest (binary ID, test name) pairs the non-incremental build runs."""
    entries = {}
    path = pathlib.Path(root) / NONINCREMENTAL_TESTS
    for number, line in enumerate(path.read_text().splitlines(), 1):
        names, _, reason = line.partition('#')
        if not names.strip():
            continue
        match = re.fullmatch(r'([\w-]+(?:::[\w-]+)?)\s+(\w+(?:::\w+)*)', names.strip(), re.ASCII)
        if not match or not reason.strip() or match.groups() in entries:
            raise ValueError(f'{NONINCREMENTAL_TESTS}:{number}: expected a unique binary ID and test name followed by # reason')
        entries[match.groups()] = None
    return tuple(entries)


def selected_nonincremental(entries, answer):
    """The listed tests selected through a whole package or an integration test file."""
    def reached(binary, name):
        package, _, target = binary.partition('::')
        if package in answer['packages']:
            return True
        if target in test_modules.FOLDED.get(package, ()):
            target = name.partition('::')[0]
        return bool(target) and f'{package}::{target}' in answer['files']

    return tuple(entries) if answer['everything'] else tuple(entry for entry in entries if reached(*entry))


# A rule that scans one crate's sources, kept as a unit test of that crate:
# its package, and the nextest filter of the rule. It runs when the crate
# changes, so a small gate does not build every such crate's tests.
CRATE_TEST_MODULES = {'romacs-display-runtime': 'time_discipline_test'}
CRATE_RULES = {crate: f'package({crate}) & test(/(^|::){module}::/)'
               for crate, module in CRATE_TEST_MODULES.items()}

# Tests too costly for every change that reaches their package, each with
# the paths that call for it beside its own file and fixtures: it runs for
# those, and in the full gate. The Lisp tree's compile (lisp_tree_compiles.rs,
# 2 to 19 minutes cold, and cold for every new build) for the compiled-Lisp
# store; the compiler's own modules, whose job is compiling Lisp to the VM's
# code (request_code, expand, variable_definitions, capture, sealed) or
# producing what an artifact holds of it (closure_key, a compiled function's
# key); and the Lisp a file's compile walks it with: romacs-compile.el, and
# the macro expansion and closure conversion it calls (macroexp, byte-run,
# bytecomp, cconv). Left to the full gate the nightly runs: a Lisp file that
# comes to fail to compile; the compiler's functions that live in lib.rs
# (Vm::compile, build_function and the rest) and the reader (reader/, which
# the compile walk reads each form through), both shared by every load and
# read by every other test; and the compile pipeline outside these paths
# (world/, batch.rs). An installer's tree compile, in a fresh store beside
# an installation and a user's environment, then a session over it
# (compiled_lisp_install), runs for the compiled-Lisp store and the compile
# world's identity: compiled_lisp/, the world store and batch.rs, which
# configures both, and main.rs, which dispatches --compile-lisp-tree and its
# --compile-lisp children; the rest of world/ is left to the full gate.
# A library under lisp/, by its name: libraries are unique on the load-path, so a rule
# naming one holds wherever the tree keeps it.
LIBRARY = r'lisp/(?:[\w.+-]+/)*'
PATH_GATED = {
    'romacs-vm-gui::lisp_tree_compiles': re.compile(
        r'^(?:crates/romacs-vm/src/compiled_lisp/'
        r'|crates/romacs-vm/src/(?:request_code|expand|variable_definitions|capture|sealed|closure_key)\.rs$'
        rf'|{LIBRARY}(?:romacs-compile|macroexp|byte-run|bytecomp|cconv)\.el$)'),
    'romacs-vm-gui::compiled_lisp_install': re.compile(
        r'^(?:crates/romacs-vm/src/(?:compiled_lisp/|world/store(?:\.rs$|/))'
        r'|crates/romacs-vm-gui/src/(?:batch|main)\.rs$)'),
}

STAGE_HARNESSES = ('display_stages', 'render_stages')

# The live harnesses a check runs for any change that reaches the editor
# (crates/romacs-vm-gui/harness/NAME_live.py, each taking --binary and --output).
HARNESSES = ('world', 'autoloads', 'completion', 'fontify', 'timers', 'popup', 'lines', 'find_file',
             'entry_prompts', 'requests', 'landing_anim', 'layout_journey', 'chrome', 'scaling', *STAGE_HARNESSES)
# More harnesses, each for the paths only it drives end to end.
HARNESS_RULES = (
    # The agent client end to end (sessions, selections and restarts, relays, tools),
    # its board a list (romacs-list.el), and its private compositor core (tools/lib/headless.py).
    (re.compile(rf'^(?:lisp/agents/.*\.el$|{LIBRARY}romacs-list\.el$|crates/romacs-mcp/'
                r'|crates/romacs-vm-gui/harness/(?:agent_live|fake_[a-z]+)\.py|tools/lib/headless\.py$)'), 'agent'),
    # A startup that fails holds its screen until the window is closed: the evaluator's end
    # (main.rs, exit.rs), the screen (loading.rs) and the Lisp errors it shows (startup.rs).
    (re.compile(r'^crates/romacs-vm-gui/src/(?:main|exit|loading|startup)\.rs$'), 'startup_failed'),
    # The host's keys as Lisp reads them (VM2-GUI-KEYS): the native translation,
    # the display's key events, the GUI keys' fallbacks and terminal bytes.
    (re.compile(r'^(?:crates/romacs-vm-gui/src/native\.rs'
                r'|crates/romacs-display-runtime/src/render_thread/(?:input|window_events)\.rs'
                rf'|crates/romacs-vm/src/terminal/keys\.rs|{LIBRARY}romacs-editing\.el$'
                r'|crates/romacs-vm-gui/harness/gui_keys_live\.py)'), 'gui_keys'),
    # The working thread: drawn by the render thread while the main VM is busy.
    (re.compile(rf'^(?:{LIBRARY}romacs-(?:working|animate)\.el$|crates/romacs-logo/src/working\.rs'
                r'|crates/romacs-display-protocol/src/text_animation\.rs'
                r'|crates/romacs-display-runtime/src/render_thread/text_animations(?:\.rs|/)'
                r'|crates/romacs-vm-gui/harness/working_live\.py)'), 'working'),
    # Lisp changed in a worktree loaded into a running session (romacs-live-update).
    (re.compile(r'^(?:lisp/session/live/romacs-live[^/]*\.el|crates/romacs-vm-gui/harness/live_update_live\.py)'),
     'live_update'),
)
EDITOR = 'romacs-vm-gui'
HARNESS_DIR = 'crates/romacs-vm-gui/harness/'

# Trees outside the crates whose files tests read, and the runtime ones a
# session of the editor reads.
DATA = ('lisp', 'test', 'etc', 'ledger', 'assets')
RUNTIME = ('lisp', 'etc')
# Paths that change nothing a test runs.  The compatibility bar's runner
# (tools/compat, its libraries and journeys) runs only when a person asks.
# The CEF release tools (tools/cef/) are checked by their Python tests alone
# (tools/tests/test_cef_packaging.py).
QUIET = re.compile(
    r'^(?:doc/|tools/tests/|tools/cef/|crates/romacs-vm-gui/harness/(?:perfbench|bench|keypath|compat)/'
    r'|tools/compat$|tools/lib/compat_[a-z_]+\.py$|tools/romacs-headless$|tools/lib/headless_mcp\.py$)'
    r'|\.md$|^(?!ledger/).*\.org$')


# Standalone commands with a Python test as their consumer. The old
# checkout entry may appear as a deletion. The packaged entry under
# crates/ is also read by Rust, and deliberately stays on the Rust path.
DESKTOP_TEST = 'tools/tests/test_install_desktop.py'
AGENTBENCH_TEST = 'crates/romacs-vm-gui/harness/agentbench/test_agentbench.py'
PYTHON_ONLY = {
    AGENTBENCH_TEST: (AGENTBENCH_TEST,),
    'tools/install-desktop': (DESKTOP_TEST,),
    'assets/romacs.desktop': (DESKTOP_TEST,),
    'tools/install.sh': ('tools/tests/test_install.py', 'tools/tests/test_cef_packaging.py'),
    'tools/dev-loop': ('tools/tests/dev_loop_test.py',),
    'tools/git-setup': ('tools/tests/test_git_setup.py',),
    'tools/worktree-prune': ('tools/tests/test_worktree_prune.py',),
}
# The fast loop can test the gate itself without recursively running a gate.
# These paths still reach everything for acceptance.
QUICK_TOOLS = {
    'Makefile': ('test_module_ert', 'test_gate_changed'),
    'tools/test-ert': ('test_module_ert', 'test_impact'),
    'tools/romacs-lint': ('test_romacs_lint',),
    'tools/dev-check': ('test_dev_check', 'test_dev_receipt'),
    'tools/lib/gate_evidence.py': ('test_gate_evidence', 'test_dev_receipt'),
    'tools/gate': ('gate_test', 'gate_vm_test', 'test_gate_changed', 'test_gate_features'),
    'tools/lib/agents_md.py': ('test_agents_md',),
    'tools/lib/ert_index.py': ('test_impact', 'test_module_ert'),
    'tools/lib/git_changes.py': ('test_gate_changed', 'test_dev_check', 'test_agents_md', 'test_impact'),
    'tools/lib/impact.py': ('test_impact', 'test_gate_changed', 'test_dev_check', 'test_gate_evidence'),
    'tools/lib/python_tests.py': ('test_python_tests',),
    'tools/lib/test_modules.py': ('test_test_modules', 'test_impact'),
}


ERT_ROOTS = ('test/packages/', 'test/romacs/lisp/')


def quick_ert(paths):
    return {p for p in paths if p.endswith('.el') and p.startswith(('lisp/', *ERT_ROOTS))}


def ert_patterns(module: str) -> list[str]:
    """Suite names used by both module and source selection."""
    patterns = [module + '-tests.el', module + '-*-tests.el']
    package, _, rest = module.partition('-')
    if rest:
        patterns += [f'{package}-test-{rest}.el', f'{package}-test-{rest}-*.el']
    return patterns


def ert_names(module, filenames):
    """Match the basename inventory once per pattern, preserving duplicate suite paths."""
    for pattern in ert_patterns(module):
        yield from fnmatch.filter(filenames, pattern)


def ert_suites(paths, lisp, tests, suites=None, *, transitive=False):
    """Follow test fixtures and literal dependencies, optionally through other libraries."""
    import ert_index
    paths = set(paths)
    if not paths:
        return {}
    indexed = {p: info for root in tests
               for p, info in ert_index.index_root(root, include_symbols=True).items()}
    if suites is None:
        suites = {p for p, info in indexed.items() if info.is_suite}
    helpers = indexed.keys() - suites
    sources = ert_index.index_root(lisp, include_symbols=False) if transitive else {}
    for p in paths - indexed.keys() - sources.keys():
        sources[p] = ert_index.scan_file(p, include_symbols=False)
    info = {**sources, **indexed}
    readers, refs = {}, {}
    # In direct mode a second edited library is a query, never a bridge.
    consumers = info if transitive else indexed
    for p, entry in consumers.items():
        for feature in entry.requires:
            readers.setdefault(feature, set()).add(p)
    wanted = {name for p in paths | helpers for name in info[p].definitions}
    for p, entry in indexed.items():
        for name in wanted & entry.symbols:
            refs.setdefault(name, set()).add(p)
    by_name = {}
    for suite in suites:
        by_name.setdefault(suite.name, []).append(suite)
    result = {}
    for path in paths:
        named = [p for name in ert_names(path.stem, by_name) for p in by_name[name]]
        result[path] = related_suites(path, named, helpers, info, readers, refs) & suites
    return result


def related_suites(path, named, helpers, info, readers, refs):
    seen = set()
    todo = [path, *named]
    while todo:
        current = todo.pop()
        if current in seen:
            continue
        seen.add(current)
        entry = info[current]
        for feature in entry.provides | {current.stem}:
            todo.extend(readers.get(feature, ()))
        if current == path or current in helpers:
            for name in entry.definitions:
                todo.extend(refs.get(name, ()))
    return seen


def quick_paths(paths):
    """Run host-dependent Python suites through the tests which supply their binaries."""
    import python_tests
    return {python_tests.ELSEWHERE.get(path, path) for path in paths}


def python_files(paths, quick=False):
    """The suites to run directly with python_tests.py, once each."""
    files = {test for path in paths for test in PYTHON_ONLY.get(path, ())}
    files.update(test for group in PYTHON_ONLY.values() for test in group if test in paths)
    if quick:
        for path in paths:
            files.update(f'tools/tests/{test}.py' for test in QUICK_TOOLS.get(path, ()))
            if re.fullmatch(r'tools/tests/(test[_-].+|.+_test)\.py', path):
                files.add(path)
    return sorted(files)


def rust_needed(paths):
    return any(path not in PYTHON_ONLY and not QUIET.search(path) for path in paths)


def workspace(metadata):
    """{package: its directory relative to the root} and {package: the
    packages that depend on it, directly or not}, from `cargo metadata`."""
    members = set(metadata['workspace_members'])
    root = pathlib.Path(metadata['workspace_root'])
    packages = [p for p in metadata['packages'] if p['id'] in members]
    dirs = {p['name']: str(pathlib.Path(p['manifest_path']).parent.relative_to(root)) for p in packages}
    users = {name: set() for name in dirs}
    for p in packages:
        for dep in p['dependencies']:
            if dep['name'] in users and dep['name'] != p['name']:
                users[dep['name']].add(p['name'])
    reach = {}
    for name in dirs:
        seen, todo = {name}, [name]
        while todo:
            for user in users[todo.pop()]:
                if user not in seen:
                    seen.add(user)
                    todo.append(user)
        reach[name] = seen
    return dirs, reach


def test_file(binary):
    """Nextest filter for the tests of the test file BINARY, `PACKAGE::FILE`:
    its own target and, in a package that has folded targets, its module in
    the one that holds it (test_modules.py). A run builds one of the two.
    Nextest refuses a filter naming a binary no package has, so a package
    without them is not asked for one."""
    package, file = binary.split('::')
    alone = f'binary_id({binary})'
    if package not in test_modules.PACKAGES:
        return alone
    folded = ' | '.join(f'binary_id({package}::{target})' for target in test_modules.FOLDED[package])
    return f'{alone} | (({folded}) & test(/^{file}::/))'


def rust_sources(root, dirs):
    """{path: text} of every Rust file under the packages' directories."""
    return {str(path.relative_to(root)): path.read_text(errors='replace')
            for d in dirs.values() for path in (root / d).rglob('*.rs') if 'target' not in path.parts}


def includers(support, sources, tests_dir):
    """The test files of TESTS_DIR that include SUPPORT (a path under it),
    directly or through another support file: those that name its file, by
    `#[path]', `include!' or any other way."""
    wanted, found, files = {support}, set(), [p for p in sources if p.startswith(tests_dir)]
    while wanted:
        name = pathlib.PurePosixPath(wanted.pop()).name
        for path in files:
            if path not in found and name in sources[path]:
                found.add(path)
                if '/support/' in path:
                    wanted.add(path)
    return {p for p in found if '/support/' not in p and p.count('/') == tests_dir.count('/')}


def harness_users(changed, root):
    """The live harnesses (HARNESSES and the rules' names) whose script is
    CHANGED (a module of HARNESS_DIR) or imports it, directly or not.
    The stage harnesses measure shared scenarios, so either selects both."""
    harness = root / HARNESS_DIR
    modules = {p.stem: p.read_text(errors='replace') for p in harness.glob('*.py')}
    wanted, found = {pathlib.PurePosixPath(changed).stem}, set()
    while wanted:
        name = wanted.pop()
        found.add(name)
        pattern = re.compile(rf'^\s*(?:import\s+{re.escape(name)}\b|from\s+{re.escape(name)}\s+import\b)', re.M)
        wanted |= {m for m, text in modules.items() if m not in found and pattern.search(text)}
    names = set(HARNESSES) | {name for _, name in HARNESS_RULES}
    users = {m[:-len('_live')] for m in found if m.endswith('_live') and m[:-len('_live')] in names}
    return users.union(STAGE_HARNESSES) if users.intersection(STAGE_HARNESSES) else users


def select(paths, root, metadata, landing=False, *, direct=False):
    """What a change to PATHS (relative to ROOT) can reach. A dict:
    everything (bool) and reasons; packages and files ({name: why}: every
    test of a package, the tests of a file `PACKAGE::FILE`); harnesses
    ({name: why}); lisp (the runtime Lisp paths, the Lisp tier's); filter, a
    nextest expression, '' when no Rust test is reached, None when everything
    runs; packages_to_build. DIRECT limits source changes to the owning
    package for the edit loop."""
    root = pathlib.Path(root)
    dirs, reach = workspace(metadata)
    by_dir = sorted(dirs.items(), key=lambda kv: -len(kv[1]))
    sources = None
    packages, files, harnesses, reasons, lisp = {}, {}, {}, [], []

    def whole(package, why):
        for name in (package,) if landing or direct else sorted(reach[package]):
            packages.setdefault(name, why if name == package else f'depends on {package} ({why})')

    def owner(path):
        return next(((name, d) for name, d in by_dir if path.startswith(d + '/')), (None, None))

    @functools.cache
    def readers(tree):
        nonlocal sources
        sources = sources or rust_sources(root, dirs)
        pattern = re.compile(rf'["/]{re.escape(tree)}/|join\("{re.escape(tree)}"\)')
        return sorted({owner(path)[0] for path, text in sources.items() if pattern.search(text)} - {None})

    paths = sorted(set(paths))
    for path in paths:
        if path in PYTHON_ONLY or QUIET.search(path):
            continue
        matched_rule = False
        for rx, name in HARNESS_RULES:
            if rx.match(path):
                harnesses.setdefault(name, path)
                matched_rule = True
        package, pdir = owner(path)
        top = path.split('/', 1)[0]
        if package:
            rest = path[len(pdir) + 1:]
            if rest.startswith('src/') or rest in ('build.rs', 'Cargo.toml') or \
                    (rest.endswith('.rs') and not re.fullmatch(r'tests/(?:support/)?[^/]+\.rs', rest)):
                whole(package, f'{rest} changed')
            elif re.fullmatch(r'tests/[^/]+\.rs', rest):
                files.setdefault(f'{package}::{pathlib.PurePosixPath(rest).stem}', f'{rest} changed')
            elif re.fullmatch(r'tests/support/[^/]+\.rs', rest):
                sources = sources or rust_sources(root, dirs)
                users = includers(path, sources, f'{pdir}/tests/')
                for user in sorted(users):
                    files.setdefault(f'{package}::{pathlib.PurePosixPath(user).stem}', f'includes {rest}')
                if not users:
                    whole(package, f'{rest}: no test file names it')
            elif rest == 'tests/all/standalone.txt' and package in test_modules.PACKAGES:
                packages.setdefault(package, f'{rest} changed')
            else:
                sources = sources or rust_sources(root, dirs)
                name = pathlib.PurePosixPath(path).name
                named = sorted(p for p, text in sources.items() if name in text)
                used = harness_users(path, root) if path.startswith(HARNESS_DIR) and path.endswith('.py') else set()
                for harness in sorted(used):
                    harnesses.setdefault(harness, f'{path} changed')
                for user in named:
                    user_package, user_dir = owner(user)
                    test = re.fullmatch(r'tests/([^/]+)\.rs', user[len(user_dir) + 1:])
                    if test:
                        files.setdefault(f'{user_package}::{test[1]}', f'names {name}')
                    else:
                        whole(user_package, f'{user} names {name}')
                if not named and not used:
                    whole(package, f'{rest}: nothing names it')
        elif top in DATA and '/' in path:
            if top == 'lisp' or path.endswith('.el'):
                lisp.append(path)
            for reader in readers(top):
                whole(reader, f'reads {top}/ ({path})')
            if top in RUNTIME:
                packages.setdefault(EDITOR, f'its sessions read {top}/ ({path})')
        elif matched_rule and path.startswith('tools/'):
            continue
        else:
            reasons.append(path)
    python = python_files(paths)
    extra = {'python': python} if python else {}
    if reasons:
        return {**extra, 'everything': True, 'reasons': reasons, 'packages': {}, 'files': {}, 'lisp': lisp, 'filter': None,
                'harnesses': {name: 'everything runs' for name in HARNESSES} | harnesses,
                'packages_to_build': sorted(dirs), 'leave': []}
    leave = []
    for test, rx in sorted(PATH_GATED.items()):
        whole_package = test.split('::')[0] in packages
        if test in files or not (whole_package or landing):
            continue
        matching = next((path for path in paths if rx.match(path)), None)
        if whole_package and matching is None:
            leave.append(test)
        elif not whole_package and matching is not None:
            files[test] = f'gated by {matching}'
    if not landing and EDITOR in packages:
        for name in HARNESSES:
            harnesses.setdefault(name, f'{EDITOR}: {packages[EDITOR]}')
    has_rust = bool(packages or files)
    rules = ([test_file(binary) for binary in STRUCTURAL] if has_rust else []) + \
            [rule for crate, rule in sorted(CRATE_RULES.items()) if crate in packages]
    terms = [f'package({name})' for name in sorted(packages)] + \
            [test_file(f) for f in sorted(files) if f.split('::')[0] not in packages] + rules
    left = ' | '.join(test_file(test) for test in leave)
    build = ({name for name in packages} | {f.split('::')[0] for f in files} |
             ({b.split('::')[0] for b in STRUCTURAL} if has_rust else set()))
    joined = ' | '.join(terms)
    return {**extra, 'everything': False, 'reasons': [], 'packages': packages, 'files': files, 'harnesses': harnesses,
            'lisp': lisp, 'filter': f'({joined}) & not ({left})' if leave else joined,
            'packages_to_build': sorted(build), 'leave': leave}


def runs(answer, root, leave=(), structural=None):
    """ANSWER (select's, including landing) as one run a package: [(package, cargo target flags,
    nextest filter)], for a caller that runs each package alone; None when
    everything runs. A package's filter keeps the terms that name it. LEAVE
    are test files, `PACKAGE::FILE` (as SLOW_RULES), that no run takes, though
    the answer reaches them, with the answer's own (`PATH_GATED`): a
    package's filter then ends `& not (...)`. STRUCTURAL defaults to whether
    ANSWER reaches any Rust package or test file."""
    if answer['everything']:
        return None
    if structural is None:
        structural = bool(answer['packages'] or answer['files'])
    leave = set(leave) | set(answer.get('leave', []))
    terms = {}
    for name in answer['packages']:
        terms.setdefault(name, []).append(f'package({name})')
    extra = set(STRUCTURAL) if structural else set()
    for name in sorted((set(answer['files']) | extra) - set(leave)):
        package = name.split('::')[0]
        if package not in answer['packages']:
            terms.setdefault(package, []).append(test_file(name))
    for crate, rule in CRATE_RULES.items():
        if crate in answer['packages']:
            terms[crate].append(rule)
    for package in terms:
        left = [test_file(name) for name in sorted(leave) if name.split('::')[0] == package]
        if left and package in answer['packages']:
            terms[package] = [f'({" | ".join(terms[package])}) & not ({" | ".join(left)})']
    def flags(package):
        if package in test_modules.PACKAGES:
            return test_modules.targets(root, package)
        # Every target that has tests, the library and binaries among them
        # where the package has them: --lib refuses a package with none.
        return ['--tests']
    return [(package, flags(package), ' | '.join(found)) for package, found in sorted(terms.items())]


def quick_runs(paths, root, metadata):
    """Unit targets of directly changed crates and directly reached test files.
    Keep folded identities. No automatic structural or downstream expansion."""
    answer = select(paths, root, metadata, direct=True)
    if answer['everything']:
        return None
    targets = {p['name']: p['targets'] for p in metadata['packages'] if p['id'] in metadata['workspace_members']}
    files = {}
    for key in answer['files']:
        package, name = key.split('::')
        files.setdefault(package, set()).add(name)
    result = []
    for package in sorted(answer['packages'].keys() | files.keys()):
        flags = []
        if package in answer['packages']:
            kinds = {kind for t in targets[package] if t['test'] for kind in t['kind']}
            if kinds & {'lib', 'proc-macro', 'rlib'}:
                flags.append('--lib')
            if 'bin' in kinds:
                flags.append('--bins')
        names = sorted(files.get(package, ()))
        folded = test_modules.package(root, package)[0] if names and package in test_modules.PACKAGES else {}
        terms = ['kind(lib) | kind(bin) | kind(proc-macro)'] if flags else []
        for target in sorted({folded.get(name, name) for name in names}):
            flags.extend(['--test', target])
            modules = [name for name in names if folded.get(name) == target]
            term = f'binary_id(={package}::{target})'
            if modules:
                term += f" & test(/^({'|'.join(modules)})::/)"
            terms.append(term)
        if not flags:
            return None
        result.append((package, flags, ' | '.join(terms) if names else 'all()'))
    return result


def metadata_of(root):
    """`cargo metadata --no-deps` of the workspace at ROOT: its packages and
    their declared dependencies, which is all `select` reads."""
    return json.loads(subprocess.run(['cargo', 'metadata', '--no-deps', '--format-version', '1', '--offline'],
                                     cwd=root, capture_output=True, text=True, check=True).stdout)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('command', choices=('select', 'plan', 'nonincremental-tests'))
    parser.add_argument('paths', nargs='*')
    parser.add_argument('--root', type=pathlib.Path, default=pathlib.Path(__file__).resolve().parents[2])
    parser.add_argument('--base', default='beta')
    parser.add_argument('--landing', action='store_true', help='select checks for a landing')
    args = parser.parse_args()
    if args.command == 'nonincremental-tests':
        try:
            print(json.dumps(nonincremental_tests(args.root)))
        except (OSError, ValueError) as error:
            parser.exit(1, f'{error}\n')
        return 0
    paths = args.paths or changed(args.root, args.base)
    answer = select(paths, args.root, metadata_of(args.root), landing=args.landing)
    print(json.dumps(answer if args.command == 'select' else runs(answer, args.root), indent=1))
    return 0


if __name__ == '__main__':
    sys.exit(main())
