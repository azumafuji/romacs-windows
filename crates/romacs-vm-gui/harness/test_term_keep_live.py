"""term_keep_live.py's comparison of the session before and after its restart."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import term_keep_live  # noqa: E402

BUFFERS = [['a.txt', 'top alpha one\n', True, 4, 'text-mode'], ['b.el', ';;; b.el\n', True, 9, 'emacs-lisp-mode']]
# restart_live.edit's three windows, then the terminal shown in the selected one.
EDITED = [['a.txt', 4, 1, False, 0, 0], ['b.el', 9, 1, False, 40, 0], ['b.el', 10, 1, True, 40, 12]]
SHOWN = [['a.txt', 4, 1, False, 0, 0], ['b.el', 9, 1, False, 40, 0], ['*romacs-term*', 812, 400, True, 40, 12]]


def observed(windows, buffers=BUFFERS, kill=';; tail'):
    return {'buffers': buffers, 'kill': kill, 'windows': windows}


class SessionEqual(unittest.TestCase):
    def test_a_restart_that_keeps_the_terminal_shown_keeps_the_windows(self):
        # The terminal printed on through the restart: its point moved.
        after = observed([*SHOWN[:2], ['*romacs-term*', 1650, 820, True, 40, 12]])
        self.assertEqual(term_keep_live.session_equal(observed(SHOWN), after),
                         {'buffers': True, 'kill': True, 'windows': True})

    def test_the_windows_before_the_terminal_opened_are_not_the_session_restarted(self):
        # romacs#369: compared with restart_live.edit's observation, the
        # windows differ by construction.
        self.assertFalse(term_keep_live.session_equal(observed(EDITED), observed(SHOWN))['windows'])

    def test_a_file_window_must_keep_its_point(self):
        after = observed([['a.txt', 1, 1, False, 0, 0], *SHOWN[1:]])
        self.assertFalse(term_keep_live.session_equal(observed(SHOWN), after)['windows'])

    def test_the_terminal_must_stay_selected(self):
        after = observed([SHOWN[0], ['b.el', 9, 1, True, 40, 0], ['*romacs-term*', 812, 400, False, 40, 12]])
        self.assertFalse(term_keep_live.session_equal(observed(SHOWN), after)['windows'])

    def test_lost_buffers_and_kill_are_said(self):
        after = observed(SHOWN, buffers=BUFFERS[:1], kill=None)
        self.assertEqual(term_keep_live.session_equal(observed(SHOWN), after),
                         {'buffers': False, 'kill': False, 'windows': True})


if __name__ == '__main__':
    unittest.main()
