#!/usr/bin/env python3
"""Check the ownership boundary of runtime Lisp sources."""
import os
import pathlib
import re
import sys
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools/lib'))
import lisp_functions as lisp  # noqa: E402
import lisp_layout  # noqa: E402
GUI_MODULES = (
    'startup', 'find-file', 'buffer-switch', 'workspace-completion',
    'editing', 'dired', 'install-command',
)



VERTICO_SOURCE = (
    ((';; Portions Copyright (C) 2021-2026 Free Software Foundation, Inc.,', None),),
    ('derived from vertico.el by', 'vertico commit c60d802'),
)

# Owned Lisp derived from FSF-copyrighted code, which keeps that notice as
# the GPL requires: file -> ((notice, the tree file it comes from, if any),
# ...) and the lines naming what it was adapted from. Every other owned
# file carries no FSF notice.
DERIVED_LISP = {
    'lisp/emacs-lisp/romacs-ert-batch.el': (
        ((';; Copyright (C) 2007-2026 Free Software Foundation, Inc.', 'lisp/emacs-lisp/ert.el'),),
        ('Adapted from GNU ert.el',)),
    'lisp/ui/romacs-frame.el': (
        ((';; Copyright (C) 1993-1994, 1996-1997, 2000-2026 Free Software\n;; Foundation, Inc.', 'lisp/frame.el'),
         (';; Copyright (C) 1992-2026 Free Software Foundation, Inc.', 'lisp/faces.el')),
        ('Adapted from GNU frame.el',)),
    'lisp/ui/romacs-custom.el': (
        ((';; Copyright (C) 1996-1997, 1999, 2001-2026 Free Software Foundation,', 'lisp/custom.el'),),
        ('Adapted from GNU custom.el',)),
    'lisp/completion/romacs-commands.el': (
        ((';; Copyright (C) 1985-1987, 1993-2026 Free Software Foundation, Inc.', 'lisp/simple.el'),),
        ('Adapted from GNU simple.el',)),
    'lisp/completion/romacs-help-completion.el': (
        ((';; Copyright (C) 1985-1986, 1993-1994, 1998-2026 Free Software\n;; Foundation, Inc.', 'lisp/help-fns.el'),),
        ('Adapted from GNU help-fns.el',)),
    'lisp/romacs-keymap.el': (
        ((';; Copyright (C) 1985-1989, 1993-1997, 1999-2026 Free Software Foundation,', None),),
        ('Adapted from GNU src/keyboard.c',)),
    'lisp/international/romacs-unidata.el': (
        ((';; Copyright (C) 2008-2026 Free Software Foundation, Inc.', None),),
        ('National Institute of Advanced Industrial Science and Technology (AIST)',
         'Adapted from GNU admin/unidata/unidata-gen.el')),
    'lisp/completion/romacs-orderless.el': (
        ((';; Portions Copyright (C) 2021-2026 Free Software Foundation, Inc.,', None),),
        ('derived from orderless.el by', 'orderless commit e271a8e')),
    'lisp/completion/romacs-complete.el': VERTICO_SOURCE,
    'lisp/completion/romacs-complete-state.el': VERTICO_SOURCE,
    'lisp/completion/romacs-complete-panel.el': VERTICO_SOURCE,
    'lisp/ui/romacs-theme.el': (
        ((';; Portions Copyright (C) 2010-2026 Free Software Foundation, Inc., from\n;; GNU Emacs lisp/color.el', None),),
        ()),
    'lisp/ui/romacs-theme-modus.el': (
        ((';; Copyright (C) 2019-2026  Free Software Foundation, Inc.', None),),
        (';; Adapted from modus-themes.el 5.3.0 by Protesilaos Stavrou',)),
}

class LispLayoutTests(unittest.TestCase):
    def romacs_files(self):
        """Romacs's own Lisp: the runtime files the bundled-autoloads scan holds, and the VM's halves."""
        return sorted([*lisp_layout.scanned_files(ROOT), *(ROOT / 'lisp/vm').glob('*.el')])

    def test_private_helpers_have_one_owner_in_a_subsystem(self):
        """Catch copied logic. Commands and simple forwarding hooks can have distinct identities."""
        def shape(node):
            return node.prefix, node.text, tuple(map(shape, node.kids))

        layout = lisp_layout.layout(ROOT)
        owners = {}
        for path in self.romacs_files():
            if not lisp.own(layout, path.relative_to(ROOT)):
                continue
            # A subsystem owns all its subdirectories, as in romacs-lint-modules.
            subsystem = path.parent.relative_to(ROOT).parts[:2]
            for form in lisp.definitions(lisp.read(lisp.read_file(path))):
                if lisp.head(form) not in ('defun', 'cl-defun', 'defsubst') or '--' not in lisp.name_of(form):
                    continue
                doc = lisp.docstring(form)
                body = [node for node in form.kids[3:] if node is not doc]
                if not body or any(lisp.head(node) == 'interactive' for node in body):
                    continue
                if len(body) == 1 and not any(lisp.head(k) and not lisp.literal(k) for k in body[0].kids):
                    continue
                key = subsystem, lisp.head(form), shape(form.kids[2]), tuple(map(shape, body))
                here = f'{path.relative_to(ROOT)} {lisp.name_of(form)}'
                first = owners.setdefault(key, here)
                self.assertEqual(first, here, f'{here} copies {first}. Share one helper.')

    def test_runtime_roots_are_explicit(self):
        layout = lisp_layout.layout(ROOT)
        for name in ('lisp', 'lisp/vm', 'lisp/' + layout['packages'], *('lisp/' + d for d in layout['directories'])):
            self.assertTrue((ROOT / name).is_dir(), f'MISSING_LISP_ROOT: {name}')
        for name in ('lisp/gnu', 'lisp/romacs', 'gnu-lisp', 'rlisp', 'lisp-bundled', 'vendor-lisp'):
            self.assertFalse((ROOT / name).exists(), f'RETIRED_LISP_ROOT: {name}')

    def test_explicit_owners_keep_loaddefs_autoloads(self):
        layout = lisp_layout.layout(ROOT)
        borrowed = 'lisp/textmodes/romacs-borrowed.el'
        self.assertFalse(lisp.own({**layout, 'files': [borrowed]}, borrowed))
        names = layout['owned']
        self.assertEqual(names, sorted(set(names)))
        for name in ('lisp/calendar/calendar-floater.el', 'lisp/org/org-romacs-engine.el',
                     'lisp/progmodes/kotlin-ts-mode.el', 'lisp/vc/vc-change.el'):
            self.assertIn(name, names)
        for name in names:
            self.assertTrue((ROOT / name).is_file(), name)
            self.assertTrue(lisp.own(layout, name), name)
            self.assertFalse(lisp_layout.is_scanned(ROOT, ROOT / name), name)

    def test_owned_modules_are_romacs_lisp(self):
        romacs = self.romacs_files()
        for name in GUI_MODULES:
            found = [p for p in romacs if p.name == f'romacs-{name}.el']
            self.assertEqual(len(found), 1, f'romacs-{name}.el: {found}')
            self.assertFalse((ROOT / 'crates/romacs-vm-gui/src' / f'{name}.el').exists(), name)
        for name in ('prelude', 'minibuf'):
            self.assertTrue((ROOT / 'lisp/vm' / f'{name}.el').is_file(), name)
            self.assertFalse((ROOT / 'crates/romacs-vm/src/prims' / f'{name}.el').exists(), name)

    def test_development_consumers_name_no_retired_tree(self):
        # One tree: lisp/gnu and lisp/romacs are gone.
        stale = re.compile(r'''(?:\}/lisp|\$(?:root|ROOT)/lisp|(?:ROOT|root)\s*/\s*['"]lisp)/(?:gnu|romacs)(?![\w-])''')
        for directory in ('tools', 'crates', 'test/gnu/tests'):
            for parent, children, files in os.walk(ROOT / directory):
                children[:] = [name for name in children if name not in ('target', '__pycache__')]
                for name in files:
                    file = pathlib.Path(parent) / name
                    # This test holds the retired trees as data.
                    if file == pathlib.Path(__file__) or file.suffix not in ('.py', '.sh', '.rs', '.nix'):
                        continue
                    with self.subTest(file=file.relative_to(ROOT)):
                        self.assertNotRegex(file.read_text(), stale, 'STALE_LISP_ROOT')

    def test_bundled_packages_are_in_lisp_packages(self):
        for relative in ('gnosis/gnosis.el', 'keymap-popup/keymap-popup.el',
                         'goto-chg/goto-chg.el', 'README.md'):
            self.assertTrue((ROOT / 'lisp/packages' / relative).is_file(), f'BUNDLED_PACKAGE_MISSING: {relative}')

    def test_owned_lisp_has_minimal_honest_headers(self):
        files = [p for p in self.romacs_files() if p.relative_to(ROOT).parts[1] != 'packages']
        self.assertTrue(files, 'NO_OWNED_LISP_SOURCES')
        for file in files:
            source = file.read_text()
            with self.subTest(file=file.relative_to(ROOT)):
                self.assertIn('SPDX-License-Identifier: GPL-3.0-or-later', source)
                self.assertIn(';;; Commentary:', source)
                derived = DERIVED_LISP.get(file.relative_to(ROOT).as_posix())
                if derived is None:
                    self.assertNotRegex(source, r'(?im)^;+.*Copyright.*(?:Free Software Foundation|FSF).*')
                else:
                    notices, lines = derived
                    for notice, upstream in notices:
                        if upstream:
                            self.assertIn(notice, (ROOT / upstream).read_text(), upstream)
                        self.assertIn(notice, source)
                    for line in lines:
                        self.assertIn(line, source)
                self.assertNotIn('This file is part of Romacs.', source)

    def test_ported_rust_keeps_its_notice(self):
        core = ROOT / 'crates/romacs-core/src'
        for name in ('fzf.rs', 'fzf/algorithm.rs', 'fzf/tests.rs'):
            with self.subTest(name=name):
                source = (core / name).read_text()
                self.assertTrue(source.startswith('// SPDX-License-Identifier: MIT\n'))
                self.assertIn('// Copyright (c) 2013-2026 Junegunn Choi', source)
                self.assertIn('commit\n// 26ff936df038b6a62ec42cf18db27b2ea2bb8ec3', source)
                self.assertIn('// The above copyright notice and this permission notice shall be included in', source)


if __name__ == '__main__':
    unittest.main()
