"""Recognize current and saved VM failures without flagging every product mention."""
import unittest

import bench


def compare(messages=(), echo=None):
    gnu = {'messages': {'lines': []}}
    romacs = {'messages': {'lines': list(messages)}, 'echo': echo}
    return bench.verdict(gnu, romacs, [], None, None)


class Diagnostics(unittest.TestCase):
    def test_an_echo_only_failure_is_an_error(self):
        for name in ('Romacs VM', 'VM2'):
            with self.subTest(name=name):
                line = f'{name} has no indirect buffer of a unibyte buffer'
                result = compare(echo=line)
                self.assertEqual('romacs-error', result['verdict'])
                self.assertEqual([f'echo: {line}'], result['romacsErrors'])

    def test_a_normal_message_can_name_romacs(self):
        line = 'Romacs loaded 3 files'
        result = compare([line], line)
        self.assertEqual('differs', result['verdict'])
        self.assertEqual([], result['romacsErrors'])

    def test_an_error_in_both_channels_is_reported_once(self):
        line = 'variable is not a Romacs VM per-buffer variable'
        self.assertEqual([line], compare([line], line)['romacsErrors'])


if __name__ == '__main__':
    unittest.main()
