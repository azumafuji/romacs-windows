#!/usr/bin/env python3
"""Every workspace crate is reachable from the repository map."""
from pathlib import Path
import re
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[2]


class ArchitectureMap(unittest.TestCase):
    links = re.findall(r'\[([^\]]+)\]\(([^)# ]+)(?:#[^)]*)?\)',
                       (ROOT / 'ARCHITECTURE.md').read_text())

    def test_every_workspace_crate_is_linked_by_name(self):
        members = tomllib.loads((ROOT / 'Cargo.toml').read_text())['workspace']['members']
        for member in members:
            with self.subTest(member=member):
                name = Path(member).name
                self.assertTrue(any(f'`{name}`' in label and Path(target).is_relative_to(member)
                                    for label, target in self.links),
                                f'Link {name} to its source in ARCHITECTURE.md')

    def test_local_links_resolve(self):
        for _, target in self.links:
            if not target.startswith(('https://', 'http://')):
                self.assertTrue((ROOT / target).exists(), target)


if __name__ == '__main__':
    unittest.main()
