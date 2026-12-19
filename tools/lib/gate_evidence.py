"""Whether a full gate receipt proves what tools/dev-check's tests stage runs.

validate(ROOT, RECEIPT, METADATA, ANSWER) returns None when RECEIPT, a parsed
tools/gate receipt, records a whole green run that passed every Rust test the
stage runs of ANSWER (impact.select's, METADATA impact.metadata_of's), and
raises ValueError naming the first reason it does not. It reads data alone:
the receipt and the tree's lists (impact.py, test_modules.py,
nonincremental_tests.txt). That the receipt is this tree's, gate's and
environment's is `tools/gate reuse`'s to check.

The gate builds the whole workspace, its features unified; the stage builds
each package alone (`-p`), whose features can differ. The receipt proves the
workspace's build, the canonical acceptance, and nothing of a package's own.
"""
import collections
import functools
import hashlib
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from gate_loader import load_gate  # noqa: E402
import impact  # noqa: E402
import test_modules  # noqa: E402

# What a receipt of one complete, green run of every test says.
FULL = {'schema': 2, 'verdict': 'GREEN', 'complete': True, 'mode': 'full', 'expr': 'all()',
        'tier': 2, 'repeat': 1, 'reason': None}
# Receipts hash each variable's value: the non-incremental tests need CARGO_INCREMENTAL=0.
NONINCREMENTAL = hashlib.sha256(b'0').hexdigest()
LIBRARY = {'lib', 'rlib', 'dylib', 'cdylib', 'staticlib', 'proc-macro'}
# The test targets the gate and the stage both run; an example or bench the
# stage's `--tests` takes, or a target behind features, they may not agree on.
RUNNABLE = LIBRARY | {'bin', 'test'}
IDENTITY = re.compile(r'([\w-]+)::([\w-]+)\$(\S+)')


def validate(root, receipt, metadata, answer):
    try:
        suites = load_gate(root).workspace_suites(metadata)
        try:
            passed = full_run(receipt, suites)
        except (KeyError, TypeError, AttributeError) as error:
            raise ValueError(f'malformed receipt: {type(error).__name__} {error}') from None
        covered(root, passed, metadata, answer)
    except OSError as error:
        raise ValueError(f'cannot read the tree: {error}') from None


def full_run(receipt, suites):
    """The identities RECEIPT passed, once it records a whole, green,
    non-incremental run of SUITES whose counts agree."""
    for key, want in FULL.items():
        if type(receipt[key]) is not type(want) or receipt[key] != want:
            raise ValueError(f'receipt {key} is {receipt[key]!r}, not {want!r}')
    if receipt['env_hashes']['build']['CARGO_INCREMENTAL'] != NONINCREMENTAL:
        raise ValueError('receipt build was incremental, not CARGO_INCREMENTAL=0')
    if receipt['suites'] != suites:
        raise ValueError(f'receipt suites are not the workspace\'s {sorted(suites)}')
    passed = receipt['passed']
    if not (isinstance(passed, list) and all(isinstance(n, str) and IDENTITY.fullmatch(n) for n in passed)
            and len(set(passed)) == len(passed)):
        raise ValueError('receipt passed is not a list of unique PACKAGE::BINARY$TEST')
    suite_of = {package: suite for suite, packages in suites.items() for package in packages}
    counts = collections.Counter(suite_of.get(name.partition('::')[0]) for name in passed)
    if set(receipt['selected']) != set(suites) or set(receipt['outcomes']) != set(suites):
        raise ValueError('malformed receipt: counts do not agree with the workspace suites')
    for suite in suites:
        outcome, selected = receipt['outcomes'][suite], receipt['selected'][suite]
        numbers = [selected, *(outcome[k] for k in ('started', 'ok', 'failed', 'timeout', 'ignored'))]
        if (any(type(n) is not int or n < 0 for n in numbers)
                or outcome['failed'] or outcome['timeout'] or not 0 < selected == outcome['ok'] == counts[suite]
                or outcome['started'] < selected + outcome['ignored']):
            raise ValueError(f'receipt {suite}: outcomes {outcome}, {selected} selected and '
                             f'{counts[suite]} passed do not agree')
    if None in counts:
        raise ValueError('receipt passed a test of a package outside its suites')
    return set(passed)


def covered(root, passed, metadata, answer):
    """Raise ValueError unless PASSED holds the stage's runs of ANSWER: each
    selected non-incremental test, a test of each file it runs and crate rule,
    and of each package's normal run, less what that run leaves."""
    targets = {p['name']: p['targets'] for p in metadata['packages'] if p['id'] in metadata['workspace_members']}
    packages, left = set(answer['packages']), set(answer['leave']) | set(impact.SLOW_RULES)
    structural = set(impact.STRUCTURAL) if answer['everything'] or packages or answer['files'] else set()
    files = ({f for f in answer['files'] if f.split('::')[0] not in packages} | structural) - left
    runs = packages | {f.split('::')[0] for f in files}
    if runs - targets.keys():
        raise ValueError(f'the selection names packages outside the workspace: {sorted(runs - targets.keys())}')
    checked = targets.keys() if answer['everything'] else runs
    odd = [f'{p}::{t["name"]}' for p in sorted(checked) for t in targets[p]
           if t.get('test') and (not set(t['kind']) <= RUNNABLE or t.get('required-features'))]
    if odd:
        raise ValueError(f'unsupported test targets, which the gate may not run as dev-check would: {odd}')
    entries = {identity(targets, *entry)
               for entry in impact.selected_nonincremental(impact.nonincremental_tests(root), answer)}
    @functools.cache
    def modules(package):
        return test_modules.package(root, package)[0]

    outside = tuple(location(modules, f) for f in left)
    normal = {n for n in passed - entries if not n.startswith(outside)}
    missing = sorted(entries - passed)
    prefixes = collections.defaultdict(list)
    for file in sorted(files):
        prefix = location(modules, file)
        prefixes[file.partition('::')[0]].append(prefix)
        if not any(n.startswith(prefix) for n in passed):
            missing.append(file)
    for crate, module in sorted(impact.CRATE_TEST_MODULES.items()):
        rule = re.compile(rf'{re.escape(crate)}::[\w-]+\$(?:\S*::)?{re.escape(module)}::')
        if (crate in packages or (answer['everything'] and crate in targets)) and not any(rule.match(n) for n in passed):
            missing.append(f'{crate} {module}')
    for package in sorted(runs):
        wanted = (package + '::',) if package in packages else tuple(prefixes[package])
        if not any(n.startswith(wanted) for n in normal):
            missing.append(f'{package} (normal run)')
    if missing:
        more = f' and {len(missing) - 5} more' if len(missing) > 5 else ''
        raise ValueError(f'the receipt passed no test of {", ".join(missing[:5])}{more}')


def identity(targets, binary, name):
    """The receipt's identity of the test NAME of BINARY, Nextest's binary ID:
    a library's is `PACKAGE`, the receipt's its target's name."""
    package, _, target = binary.partition('::')
    candidates = targets.get(package, ())
    if target:
        found = next((t['name'] for t in candidates if t['name'] == target and 'test' in t['kind']), None)
    else:
        found = next((t['name'] for t in candidates if set(t['kind']) & LIBRARY), None)
    if found is None:
        raise ValueError(f'{impact.NONINCREMENTAL_TESTS}: {binary} is no library or test target of the workspace')
    return f'{package}::{found}${name}'


def location(modules, binary):
    """The receipt's prefix for the tests of the test file BINARY,
    `PACKAGE::FILE`: its own target's, or its module's in the folded target
    that holds it (MODULES, test_modules.package's)."""
    package, file = binary.split('::')
    folded = modules(package) if package in test_modules.PACKAGES else {}
    return f'{package}::{folded[file]}${file}::' if file in folded else f'{binary}$'
