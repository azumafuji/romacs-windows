#!/usr/bin/env python3
"""The Lisp calls to GNU DEFUNs Romacs leaves undefined, held to their gaps.

`ledger/defun-gaps/NAME` holds why the GUI world lacks GNU's DEFUN NAME
(crates/romacs-vm-gui/src/defun_census.rs keeps that set true). Its first line
is the reason; each further line `called: FILE FUNCTION` names a place under
lisp/ that calls NAME unguarded, so that call signals `void-function` when it
runs. FUNCTION is the name of the definition around the call (a method's
generic function), `top-level` outside one. The file is named for NAME, with
`%` and each character Windows forbids in a file name written `%XX`
(`lcms-jab-%3Ejch` for `lcms-jab->jch`), so Git can check it out there.

A call is `(NAME ...)`, `#'NAME` or `(function NAME)` in evaluated code: not
in quoted data, a backquoted template outside its unquotes, binding names,
argument lists or a method's qualifiers. A symbol quoted as data (`'NAME`) is
none. A symbol's name is read as the reader reads it (`x\\-y` is `x-y`).

A call is guarded where a test proves NAME bound before it runs: a test
`(fboundp 'NAME)` or `(functionp 'NAME)` proves it when true; `(not T)` or
`(null T)` swaps what T proves when true and when false; `(and T ...)` proves
when true what each of its tests does. A test that may change something (a
call outside PURE, or an `and` holding one) loses every proof made before
it, an enclosing form's included. Nothing else proves anything, `or`
included. The then-part of an `if` and the body of a
`when` or `while` run when their test is true, the else-part of an `if` and
the body of an `unless` when it is false; a later form of an `and` after its
earlier tests are true; a `cond` clause's body when its test is true and every
earlier test false.

A listed FILE is the library a record named, wherever the tree keeps it now:
the path itself while it exists, else the one file of its library name on the
load-path (a record made before a move names the moved file; one of a file
gone, or of a name the load-path finds twice, stays as written, and gone).

`check` fails on an unguarded call its gap does not list, on a listed call
that is gone and on a line of a fragment that is neither; `report` prints
every gap with its reason and its calls.

usage: gap_callers.py check|report [--root ROOT]
"""
import argparse
import functools
import re
import sys
from collections import namedtuple
from pathlib import Path
from types import MappingProxyType
from urllib.parse import unquote

sys.path.insert(0, str(Path(__file__).resolve().parent))
import lisp_functions as lf  # noqa: E402
import lisp_layout  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
GAPS = 'ledger/defun-gaps'
# What a gap's file name writes `%XX': what Windows forbids, and `%' itself.
ESCAPED = re.compile(r'[%<>:"/\\|?*]')
CALLED = 'called: '
TOP = 'top-level'
EMPTY = frozenset()
# Forms whose second element is a test: an `if' runs its then-part when the
# test is true and the rest when false, `unless' its body when false, the
# others their body when true.
THEN_ONLY = ('if', 'if-let', 'if-let*')
WHEN_TRUE = ('when', 'when-let', 'when-let*', 'and-let*', 'while')
GUARDS = ('fboundp', 'functionp')
NEGATIONS = ('not', 'null')
BINDERS = ('let', 'let*', 'letrec', 'dlet', 'if-let', 'when-let', 'if-let*', 'when-let*', 'and-let*',
           'while-let', 'pcase-let', 'pcase-let*', 'cl-letf', 'cl-letf*')
LOCAL_FUNCTIONS = ('cl-flet', 'cl-flet*', 'cl-labels', 'cl-macrolet')
# Definers whose third element is no argument list.
NO_ARGLIST = ('define-minor-mode', 'define-globalized-minor-mode', 'define-derived-mode')
CLAUSES = ('cond', 'pcase', 'pcase-exhaustive', 'cl-case', 'cl-ecase', 'cl-typecase', 'cl-etypecase')
# What splits a file's text, its escapes dropped, into words that hold every
# symbol the reader can make of it: a cheap test before a file is read.
DELIMITERS = re.compile(r"[\s()\[\]\";'`,#]+")
# What may run between a guard and the call it guards: each reads, or sets
# only variables, so it cannot unbind what the guard proved.
PURE = frozenset(('fboundp', 'functionp', 'boundp', 'featurep', 'not', 'null', 'and', 'or', 'eq', 'eql',
                  'equal', 'memq', 'member', 'stringp', 'symbolp', 'consp', 'listp', 'integerp', 'numberp',
                  'display-graphic-p', 'window-system', 'framep', 'bufferp', 'windowp', 'quote', 'function',
                  # and those real guards in lisp/ read between: arithmetic,
                  # event and frame readers, `string-match' (match data only)
                  'car', 'cdr', '<', '>', '<=', '>=', '=', '+', '-', 'abs', 'string-match',
                  'gnutls-available-p', 'event-start', 'event-end', 'posn-window', 'posn-x-y',
                  'frame-pixel-width', 'frame-pixel-height', 'mouse-absolute-pixel-position',
                  # assignment and list building, which leave function cells alone
                  'setq', 'progn', 'list', 'cons', 'append', 'length',
                  # control forms, pure when every form in them is
                  'if', 'when', 'unless'))
MARKS = re.compile(r"#'|,@|,|'|`")
ESCAPE = re.compile(r'\\(.)', re.S)

# RECORDED: {file: the path its record wrote} of each listed file read as moved.
Gap = namedtuple('Gap', 'reason called malformed recorded', defaults=(MappingProxyType({}),))
Call = namedtuple('Call', 'name file caller line')


def fragment(text):
    """Gap of a fragment's TEXT: its reason line, its {(file, function)}
    calls, and [(line number, line)] of each later line that is no
    `called: FILE FUNCTION'."""
    lines = text.splitlines()
    called, malformed = set(), []
    for number, line in enumerate(lines[1:], 2):
        rest = line[len(CALLED):] if line.startswith(CALLED) else ''
        fields = rest.split()
        if len(fields) == 2 and rest == ' '.join(fields):
            called.add(tuple(fields))
        else:
            malformed.append((number, line))
    return Gap(lines[0].strip() if lines else '', called, malformed)


def gap_file(name):
    """The name of the file that holds the gap NAME; `unquote' gives NAME back."""
    return ESCAPED.sub(lambda match: f'%{ord(match[0]):02X}', name)


def misnamed(file):
    """Why FILE is not the name `gap_file' gives its gap, or None."""
    name = unquote(file)
    right = gap_file(name)
    if file == right:
        return None
    return f'{GAPS}/{file}: the file of the gap {name} is {right}; fix: rename it {right}, or remove it if {right} is there'


def moved(gap, where):
    """GAP with each listed file where WHERE, a function of a recorded path, finds it now."""
    now = {(file, caller): where(file) for file, caller in gap.called}
    return gap._replace(called={(now[file, caller], caller) for file, caller in gap.called},
                        recorded=MappingProxyType({now[key]: key[0] for key in now if now[key] != key[0]}))


def gaps(root):
    """{name: Gap} of ROOT's defun gaps, each listed file where ROOT keeps its library now.
    A ValueError names each misnamed file, so no two hold one gap."""
    paths = sorted((Path(root) / GAPS).iterdir())
    wrong = [why for why in (misnamed(path.name) for path in paths) if why]
    if wrong:
        raise ValueError('\n'.join(wrong))
    where = functools.cache(functools.partial(lisp_layout.current_path, root))
    return {unquote(path.name): moved(fragment(path.read_text()), where) for path in paths}


def sources(root):
    """(path, text) of each Lisp file git has, or would have, under ROOT's lisp/."""
    names = lf.git(root, 'ls-files', '-z', '--cached', '--others', '--exclude-standard', '--', 'lisp').split('\0')
    paths = [(name, Path(root) / name) for name in names if name.endswith('.el')]
    return [(name, lf.read_file(path)) for name, path in paths if path.is_file()]


def symbol(text):
    """The name the reader makes of the symbol written TEXT: `\\' escapes."""
    return ESCAPE.sub(r'\1', text) if '\\' in text else text


def head(node):
    """The name of the symbol NODE, a list no quote or backquote prefixes, starts with, or None."""
    h = lf.head(node) if not any(mark in node.prefix for mark in "'`") else None
    return symbol(h) if h else None


def quoted_symbol(node):
    """The symbol NODE quotes: `'S', `#'S', `(quote S)' or `(function S)'; else None."""
    if node.kind == 'atom':
        return symbol(node.text) if node.prefix in ("'", "#'") else None
    if head(node) in ('quote', 'function') and len(node.kids) == 2 and node.kids[1].kind == 'atom':
        return symbol(node.kids[1].text)
    return None


def caller_name(form):
    """The name of definition FORM: its symbol, or a list name such as
    `(setf x)' written without blanks, so a `called:' line has two fields."""
    if len(form.kids) < 2:
        return '?'
    name = form.kids[1]
    return symbol(name.text) if name.kind == 'atom' else '-'.join(lf.written(name).split())


def proves(test, guards):
    """(TRUE, FALSE): the names proved bound once TEST, run where GUARDS are,
    is true, and once it is false.  A test that may change something loses
    GUARDS; a guard adds its name, `not' and `null' swap, `and' runs its
    tests in turn."""
    h, kids = head(test), test.kids
    if h in GUARDS and len(kids) == 2 and quoted_symbol(kids[1]):
        return guards | {quoted_symbol(kids[1])}, guards
    if h in NEGATIONS and len(kids) == 2:
        true, false = proves(kids[1], guards)
        return false, true
    kept = guards if not guards or pure(test) else EMPTY
    if h == 'and':
        return and_guards(kids[1:], guards)[1], kept
    return kept, kept


def pure(node):
    """Whether evaluating NODE can unbind no function: data, a variable, a
    `let' of such forms, a call of a PURE function whose arguments are such
    forms, or a `lambda', which runs nothing."""
    if node.kind != 'list' or lf.literal(node):
        return True
    h, kids = head(node), node.kids
    if h == 'lambda':
        return True
    if h in ('let', 'let*') and len(kids) > 1 and kids[1].kind == 'list':
        values = [v for b in kids[1].kids if b.kind == 'list' for v in b.kids[1:]]
        return all(pure(k) for k in values + kids[2:])
    return h in PURE and all(pure(k) for k in kids[1:])


def and_guards(tests, guards):
    """([names proved bound as each of TESTS, an `and''s, runs], names proved
    once all were true), from GUARDS."""
    before = []
    for test in tests:
        before.append(guards)
        guards = proves(test, guards)[0]
    return before, guards


def threaded(forms, guards):
    """[(form, names proved bound where it runs)] of FORMS run in turn from
    GUARDS: a form that may change something loses them for the forms after it."""
    out = []
    for form in forms:
        out.append((form, guards))
        guards = guards if not guards or pure(form) else EMPTY
    return out


def guarded_kids(node, guards):
    """[(kid, names proved bound where it runs)] of NODE, a list run where
    GUARDS are, by its tests."""
    h, kids = head(node), node.kids
    if h == 'and':
        return list(zip(kids, and_guards(kids, guards)[0]))
    if h in THEN_ONLY + WHEN_TRUE + ('unless',) and len(kids) > 2:
        true, false = proves(kids[1], guards)
        if h in THEN_ONLY:
            return [(kids[0], guards), (kids[1], guards), (kids[2], true)] + threaded(kids[3:], false)
        return [(kids[0], guards), (kids[1], guards)] + threaded(kids[2:], false if h == 'unless' else true)
    return threaded(kids, guards)


def arglist_at(node):
    """Where definition NODE's argument list is: a method's is its first list
    after its name and qualifiers; None for a definer that has none."""
    h = head(node)
    if h in NO_ARGLIST:
        return None
    if h == 'cl-defmethod':
        return next((i for i, k in enumerate(node.kids[2:], 2) if k.kind == 'list' and k.text == '('), None)
    return 2 if len(node.kids) > 2 and node.kids[2].kind == 'list' else None


def evaluated(node, guards):
    """[(kid, names proved bound where it runs)] of NODE's kids that are
    code, run where GUARDS are: binding names, argument lists, clause
    patterns and a guard's quoted symbol left out."""
    h, kids = head(node), node.kids
    if h in GUARDS and len(kids) == 2 and quoted_symbol(kids[1]):
        return []
    if h in lf.DEFINERS:
        skip = arglist_at(node)
        code = [k for i, k in enumerate(kids) if i != skip]
    elif h == 'lambda':
        code = kids[2:]
    elif h in BINDERS and len(kids) > 1 and kids[1].kind == 'list':
        return threaded([v for b in kids[1].kids if b.kind == 'list' for v in b.kids[1:]] + kids[2:], guards)
    elif h in LOCAL_FUNCTIONS and len(kids) > 1:
        code = [v for b in kids[1].kids if b.kind == 'list' for v in b.kids[2:]] + kids[2:]
    elif h == 'condition-case':
        code = kids[2:3] + [v for c in kids[3:] if c.kind == 'list' for v in c.kids[1:]]
    elif h in CLAUSES:
        return clause_kids(node, guards)
    else:
        return guarded_kids(node, guards)
    return [(k, guards) for k in code]


def clause_kids(node, guards):
    """[(kid, names proved bound where it runs)] of a `cond' or `pcase'-like
    NODE run where GUARDS are.  A `cond' clause's test runs once every
    earlier test was false, its body once its own was true too; other
    clauses' patterns are no code."""
    if head(node) != 'cond':
        return [(k, guards) for k in node.kids[1:2]] + \
            [(k, guards) for c in node.kids[2:] if c.kind == 'list' for k in c.kids[1:]]
    out = []
    for clause in node.kids[1:]:
        if clause.kind != 'list' or not clause.kids:
            continue
        true, false = proves(clause.kids[0], guards)
        out += [(clause.kids[0], guards)] + threaded(clause.kids[1:], true)
        guards = false
    return out


def unquoted(prefix, depth):
    """(DEPTH, SHARP) after the reader macros PREFIX at backquote DEPTH:
    `\\`' adds a level, `,' and `,@' take one; SHARP when a `#'' quotes an
    evaluated form. None when a `'' makes evaluated code data."""
    sharp = False
    for mark in MARKS.findall(prefix):
        if mark == '`':
            depth += 1
        elif mark in (',', ',@'):
            depth = max(depth - 1, 0)
        elif depth == 0:
            if mark == "'":
                return None
            sharp = True
    return depth, sharp


def calls(path, text, names):
    """[Call] of each unguarded call in TEXT, the file PATH, to one of NAMES."""
    line_of, out = lf.line_index(text), []

    def visit(node, caller, guarded, depth):
        shifted = unquoted(node.prefix, depth)
        if shifted is None:
            return
        depth, sharp = shifted
        if depth > 0 or node.kind != 'list':
            name = symbol(node.text) if node.kind == 'atom' and sharp else None
            if name in names and name not in guarded:
                out.append(Call(name, path, caller, line_of(node.start)))
            for kid in node.kids if depth > 0 else ():
                visit(kid, caller, guarded, depth)
            return
        h = head(node)
        if node.text != '(' or h == 'quote':
            return
        called = quoted_symbol(node) if h == 'function' else h
        if called in names and called not in guarded:
            out.append(Call(called, path, caller, line_of(node.start)))
        inner = caller_name(node) if h in lf.DEFINERS else caller
        kids = [(k, guarded) for k in node.kids[1:] if k.kind == 'list'] if h == 'function' \
            else evaluated(node, guarded)
        for kid, guards in kids:
            visit(kid, inner, guards, 0)

    for form in lf.read(text):
        visit(form, TOP, EMPTY, 0)
    return out


def tree_calls(root, names):
    """([Call] under ROOT's lisp/ to NAMES, [files that do not read])."""
    found, errors = [], []
    for path, text in sources(root):
        if names.isdisjoint(DELIMITERS.split(text.replace('\\', ''))):
            continue
        try:
            found += calls(path, text, names)
        except lf.ReadError as exc:
            errors.append(f'{path}: does not read ({exc}); fix: balance it, or teach tools/lib/lisp_functions.py its syntax')
    return found, errors


def problems(found, known):
    """Why FOUND, the tree's calls, disagree with KNOWN, the gaps' listed ones."""
    sites = {(c.name, c.file, c.caller): c for c in found}
    out = [f'{c.file}:{c.line}: {c.caller} calls {c.name}, which Romacs lacks ({known[c.name].reason}); '
           f'fix: define {c.name}, guard the call with (fboundp \'{c.name}), or add '
           f'`{CALLED}{c.file} {c.caller}` to {GAPS}/{gap_file(c.name)}'
           for (name, file, caller), c in sorted(sites.items()) if (file, caller) not in known[name].called]
    for name, gap in sorted(known.items()):
        out += [f'{GAPS}/{gap_file(name)}:{number}: {line!r} is no `{CALLED}FILE FUNCTION`; '
                f'fix: write it so, or remove it' for number, line in gap.malformed]
        out += [f'{GAPS}/{gap_file(name)}: lists {gap.recorded.get(file, file)} {caller}, which no longer calls {name} unguarded; '
                f'fix: remove that line' for file, caller in sorted(gap.called) if (name, file, caller) not in sites]
    return out


def report(found, known):
    """Each gap with an unguarded call: its reason, then its calls."""
    by_name = {}
    for c in sorted(found, key=lambda c: (c.file, c.line)):
        by_name.setdefault(c.name, []).append(f'  {c.file}:{c.line} {c.caller}')
    return '\n'.join(f'{name}: {known[name].reason}\n' + '\n'.join(lines)
                     for name, lines in sorted(by_name.items(), key=lambda item: (known[item[0]].reason, item[0])))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('command', choices=['check', 'report'])
    parser.add_argument('--root', type=Path, default=ROOT)
    args = parser.parse_args()
    try:
        known = gaps(args.root)
    except ValueError as exc:
        print(exc, file=sys.stderr)
        return 1
    found, errors = tree_calls(args.root, set(known))
    for line in errors:
        print(line, file=sys.stderr)
    if args.command == 'report':
        print(report(found, known))
        return 1 if errors else 0
    wrong = problems(found, known)
    for line in wrong:
        print(line, file=sys.stderr)
    return 1 if wrong or errors else 0


if __name__ == '__main__':
    sys.exit(main())
