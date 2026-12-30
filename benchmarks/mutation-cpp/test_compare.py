import sqlite3
import tempfile
import unittest
from pathlib import Path

from compare import mull_verdicts, reconcile, write_verdicts


class Reports(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def report(self, index, status):
        with sqlite3.connect(self.root / f"{index}.sqlite") as rows:
            rows.execute("create table mutant(mutator, line_number, column_number, execution_status, mutant_id)")
            rows.execute("insert into mutant values ('op', 7, 4, ?, ?)", (status, f"op:{self.root}/file.cc:7:4"))

    def test_missing_program_prevents_a_false_survivor(self):
        self.report(0, 2)
        with self.assertRaisesRegex(ValueError, "1.sqlite"):
            mull_verdicts(self.root, self.root, 2)
        self.report(1, 1)
        self.assertEqual(mull_verdicts(self.root, self.root, 2), {("file.cc", 7, 4, "op"): "detected"})

    def test_unknown_status_and_empty_suite_are_errors(self):
        with self.assertRaises(ValueError):
            mull_verdicts(self.root, self.root, 0)
        self.report(0, 123)
        with self.assertRaisesRegex(ValueError, "123"):
            mull_verdicts(self.root, self.root, 1)

    def test_keep_each_round_including_timeouts(self):
        a = ("a", 1, 2, "op")
        b = ("b", 1, 2, "op")
        p = self.root / "round.jsonl"
        write_verdicts(p, {b: "survived", a: "timeout"})
        self.assertEqual(p.read_text(), '["a", 1, 2, "op", "timeout"]\n["b", 1, 2, "op", "survived"]\n')
        self.assertEqual(reconcile([{a: "killed", b: "survived"}, {a: "timeout"}]), {a: "varies", b: "varies"})
        self.assertEqual(reconcile([{a: "timeout", b: None}]), {a: "detected", b: "undecided"})
