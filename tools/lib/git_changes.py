"""Paths changed since a branch point, in the working tree or a frozen submission."""
import os
import subprocess


def trunk(wt, base='beta'):
    """BASE, or origin/BASE in a clone that has only the remote-tracking trunk."""
    def resolves(rev):
        return subprocess.run(['git', 'rev-parse', '--verify', '--quiet', rev], cwd=wt,
                              stdout=subprocess.DEVNULL).returncode == 0
    return f'origin/{base}' if not resolves(base) and resolves(f'origin/{base}') else base


def changed(root, base='beta', *, tree=None):
    """Paths since ROOT's merge base with BASE, in the worktree or a frozen TREE."""
    def names(*args):
        data = subprocess.check_output(['git', *args], cwd=root)
        return {os.fsdecode(name) for name in data.split(b'\0') if name}

    since = subprocess.check_output(['git', 'merge-base', 'HEAD', trunk(root, base)], cwd=root, text=True).strip()
    diff = ('diff', '--name-only', '--no-renames', '-z', since)
    if tree is not None:
        return sorted(names(*diff, tree))
    return sorted(names(*diff) | names('ls-files', '-o', '--exclude-standard', '-z'))
