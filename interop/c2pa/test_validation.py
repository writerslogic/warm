# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

import unittest

from generator import Rejected
from validation import validation_time


class ValidationTime(unittest.TestCase):
    def test_exact_offsets_fractions_and_epoch_boundaries(self):
        for text, expected in (("1970-01-01T00:00:00Z", (0, 0)),
                               ("1969-12-31T23:59:59.999999999Z", (-1, 999999999)),
                               ("1970-01-01T01:00:00.123456789+01:00", (0, 123456789)),
                               ("0001-01-01T00:00:00Z", (-62135596800, 0)),
                               ("9999-12-31T23:59:59Z", (253402300799, 0))):
            self.assertEqual(validation_time(text), expected)

    def test_invalid_and_ambiguous_instants_are_rejected(self):
        for value in (None, "@now", "2026-02-30T00:00:00Z", "2026-01-01", "2026-01-01T00:00:00-00:00",
                      "2026-01-01T00:00:00+24:00", "2026-01-01T00:00:00.1234567890Z", "2016-12-31T23:59:60Z"):
            with self.subTest(value=value), self.assertRaises(Rejected):
                validation_time(value)


if __name__ == "__main__":
    unittest.main()
