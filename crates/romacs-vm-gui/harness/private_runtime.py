"""The runtime directories of a live harness's private tree.

A tree ROOT holds its session's HOME and work directory.  The
compositor's runtime directory is ROOT itself, so its socket, ROOT/wayland-N,
keeps a path short enough to bind (a socket address holds 108 bytes); its
clients are given that path whole as WAYLAND_DISPLAY.  The editor's is
ROOT/run, apart from HOME and the work directory as /run/user is on a real
system: a file under the editor's runtime directory is a memory-only file
to it (lisp/romacs/session/romacs-ram-files.el), with no backup, no auto-save and
no place in a restart's session image.
"""
from pathlib import Path


def editor_runtime(root):
    """ROOT/run, the editor's runtime directory: made, private to its user."""
    run = Path(root) / 'run'
    run.mkdir(mode=0o700, exist_ok=True)
    run.chmod(0o700)
    return run


def runtime_env(root):
    """The runtime directory entry of the environment of ROOT's editor and
    of the compositor's clients: ROOT/run, made as the compositor starts
    (`compositor_env')."""
    return {'XDG_RUNTIME_DIR': str(Path(root) / 'run')}


def compositor_env(env, root):
    """ENV as ROOT's compositor is run with: its runtime directory ROOT.
    The editor's, which it starts before, is made."""
    editor_runtime(root)
    return dict(env, XDG_RUNTIME_DIR=str(root))
