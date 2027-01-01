import sqlite3
import tempfile
import unittest
from pathlib import Path

from compare import mull_verdicts, place, reconcile, write_verdicts


class Operators(unittest.TestCase):
    def operator(self, source, kind, before, after, original, replacement):
        line = source.encode()
        start = line.index(before.encode()) + 1
        mutant = {
            "id": f"file.cc:1:{start}-1:{start + len(before)}:{kind}:{after}",
            "file": "file.cc", "mutator": kind, "original": original, "replacement": replacement,
            "span": {"start": [1, start], "end": [1, start + len(before)]},
        }
        return place(mutant, [line])

    def test_operator_spans_count_bytes_after_utf8(self):
        self.assertEqual(self.operator("    /* π */ ++x;", "UpdateOperator", "++", "--", "++x", "--x"),
                         ("file.cc", 1, 14, "cxx_pre_inc_to_pre_dec"))
        self.assertEqual(self.operator("    /* café */ n--;", "UpdateOperator", "--", "++", "n--", "n++"),
                         ("file.cc", 1, 18, "cxx_post_dec_to_post_inc"))
        self.assertEqual(self.operator("    /* Ω */ if (x != n)", "EqualityOperator", "!=", "==", "x != n", "x == n"),
                         ("file.cc", 1, 20, "cxx_ne_to_eq"))
        self.assertEqual(self.operator("        /* résumé */ return x + n;", "ArithmeticOperator", "+", "-", "x + n", "x - n"),
                         ("file.cc", 1, 33, "cxx_add_to_sub"))

    def test_a_bad_update_cannot_count_as_a_match(self):
        with self.assertRaisesRegex(ValueError, "unknown update"):
            self.operator("n += 2;", "UpdateOperator", "+=", "++", "n += 2", "n++")
        with self.assertRaisesRegex(ValueError, "inconsistent update"):
            self.operator("++n;", "UpdateOperator", "++", "--", "++n", "n--")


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
