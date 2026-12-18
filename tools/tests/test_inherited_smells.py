"""Review inherited Lisp without counting generated data or adjacent runtime code."""
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'lib'))
import smells  # noqa: E402


class InheritedSmellsTest(unittest.TestCase):
    def test_mixed_directory_and_unreadable_source(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            domain = root / 'lisp/files'
            domain.mkdir(parents=True)
            (domain.parent / 'bundled.json').write_text(json.dumps({
                'directories': ['files'], 'runtime': ['lisp/files/runtime.el'],
                'owned': ['lisp/files/owned.el'], 'files': [], 'packages': 'packages',
                'off_path': ['vm']}))
            (domain.parent / 'GENERATED').write_text('lisp/files/table.el\nlisp/files/ldefs-boot.el\n')
            for name in ('romacs-files', 'owned', 'runtime', 'table', 'loaddefs', 'ldefs-boot'):
                (domain / f'{name}.el').write_text('(')
            nested = root / 'lisp/packages/example/extras'
            nested.mkdir(parents=True)
            (nested / 'helper.el').write_text('(')
            source = domain / 'dired.el'
            source.write_text('(defun example ()\n' + '  1\n' * 801 + ')\n')
            report, errors = smells.inherited_report(root)
            self.assertEqual(errors, [])
            self.assertIn('1 inherited libraries, 1 functions', report)
            self.assertIn('803 lisp/files/dired.el', report)
            self.assertIn('lisp/files/dired.el:1 example', report)
            source.write_text('(')
            self.assertIn('lisp/files/dired.el', smells.inherited_report(root)[1][0])


if __name__ == '__main__':
    unittest.main()
