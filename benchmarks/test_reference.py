"""Lock the exact input and the exact must-keep checks, independent of both CLIs."""
import hashlib
import json
from pathlib import Path
import unittest

from corpus import cases


def signature(case):
    data = [case.category, case.name, case.raw, case.rtk, case.status, case.exact, case.checks]
    encoded = json.dumps(data, sort_keys=True, separators=(",", ":")).encode()
    return hashlib.sha256(encoded).hexdigest()


class Reference(unittest.TestCase):
    def test_fixed_comparison(self):
        reference = json.loads(Path(__file__).with_name("reference.json").read_text())
        actual = list(cases())
        self.assertEqual([c.name for c in actual], [r["name"] for r in reference])
        for case, row in zip(actual, reference):
            self.assertEqual(signature(case), row["signature"], case.name)
            self.assertEqual(set(case.checks) | {"exit"} | ({"byte_exact"} if case.exact else set()),
                             set(row["facts"]), case.name)
        for key, total in [("input", 14269), ("tessbit", 13601), ("rtk", 5189)]:
            self.assertEqual(sum(row[key] for row in reference), total)
        self.assertEqual(sum(len(r["facts"]) for r in reference), 101)
        self.assertEqual(sum(len(r["rtk_missing"]) for r in reference), 21)
