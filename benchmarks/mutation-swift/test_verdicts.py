import unittest

from verdicts import compare_round


class SwiftVerdicts(unittest.TestCase):
    def setUp(self):
        self.muter = {
            "location": {"start": {"line": 6, "column": 7}},
            "mutatorName": "SwapBooleanLiteral",
            "status": "Survived",
        }
        self.report = {"files": {"a.swift": {"mutants": [self.muter]}}}
        self.row = {
            "file": "a.swift", "mutator": "SwapBooleanLiteral",
            "span": {"start": [5, 7]}, "original": "true", "replacement": "false",
            "strong": {"status": "survived"},
        }
        self.disputes = {}

    def record(self, at, *rows):
        # There is one extra comment above the mutation in Muter's copy.
        return compare_round(at, self.report, rows, {"a.swift": [3]}, self.disputes)["joined"]

    def test_disagree_after_agreeing_then_reverse(self):
        self.assertEqual(self.record(0, self.row)["same"], 1)
        self.muter["status"] = "Killed"
        self.assertEqual(self.record(1, self.row)["same"], 0)
        self.muter["status"] = "Survived"
        self.assertEqual(self.record(2, dict(self.row, strong={"status": "killed"}))["same"], 0)
        dispute, = self.disputes.values()
        self.assertEqual(dispute["rounds"], [
            {"round": 1, "muter": "Killed", "supercov": "survived"},
            {"round": 2, "muter": "Survived", "supercov": "killed"},
        ])

    def test_unmatched_and_unjudged_are_not_agreement(self):
        with self.assertRaisesRegex(ValueError, "no shared verdicts"):
            self.record(0)
        with self.assertRaisesRegex(ValueError, "no shared verdicts"):
            self.record(0, dict(self.row, strong={"status": "unviable"}))

    def test_ambiguous_pairs_are_rejected(self):
        with self.assertRaisesRegex(ValueError, "duplicate Supercov"):
            self.record(0, self.row, self.row)
        self.report["files"]["a.swift"]["mutants"].append(self.muter)
        with self.assertRaisesRegex(ValueError, "duplicate Muter"):
            self.record(0, self.row)
