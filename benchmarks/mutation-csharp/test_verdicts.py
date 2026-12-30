import unittest

from verdicts import COMMENT, compare, edited, replay, stryker_rows, test_counts as counts_of_tests, verdicts


ID = "Foo.cs:1:4-1:9:BooleanLiteral:false"
OTHER = [(("Foo.cs", 1, 4, 1, 9), "Boolean", "false", "Killed")]


class Verdicts(unittest.TestCase):
    def test_only_repeat_differs(self):
        counts, conflicts = compare({ID: "killed"}, {ID: "survived"}, OTHER)
        self.assertEqual([{"judgedByBoth": 1, "same": n} for n in (1, 0)], counts)
        self.assertEqual(list(conflicts.values()), [{"again": "survived"}])

    def test_replay_once_when_both_differ(self):
        _, conflicts = compare({ID: "survived"}, {ID: "no-coverage"}, OTHER)
        self.assertEqual(list(conflicts.values()), [{"first": "survived", "again": "no-coverage"}])

    def test_incomplete_or_duplicate_reports_fail(self):
        one = {ID: "killed"}
        row = b'{"id":"a","status":"killed"}\n'
        for data in (b"", row * 2):
            with self.assertRaises(ValueError):
                verdicts(data)
        for again, theirs in (({}, OTHER), (one, OTHER * 2), ({ID: "unviable"}, OTHER)):
            with self.assertRaises(ValueError):
                compare(one, again, theirs)

    def test_locations_skip_only_added_comments(self):
        at = {"start": {"line": 5, "column": 4}, "end": {"line": 6, "column": 10}}
        mutant = dict(location=at, mutatorName="Statement", replacement=";", status="Killed")
        entry = dict(source=f"  {COMMENT}\n[A]\n\t{COMMENT}\r\n[B]\nx\ny", mutants=[mutant])
        mapped, = stryker_rows("a.cs", entry, True)
        self.assertEqual(mapped[0], ("a.cs", 3, 4, 4, 10))
        unchanged, = stryker_rows("a.cs", entry, False)
        self.assertEqual(unchanged[0], ("a.cs", 5, 4, 6, 10))
        at["start"]["line"] = 3
        with self.assertRaisesRegex(ValueError, "benchmark comment"):
            list(stryker_rows("a.cs", entry, True))

    def test_replay_preserves_bom_and_crlf_and_uses_utf16_columns(self):
        data = '\ufeff// C#\r\n"🌱" == x;\r\n'.encode()
        self.assertEqual(edited(data, ("a.cs", 2, 6, 2, 8), "!="), data.replace(b"==", b"!="))
        self.assertEqual(edited(b"a\nb", ("a.cs", 1, 1, 2, 2), "c"), b"c")
        for place in [(0, 1, 1, 1), (2, 6, 2, 6), (2, 3, 2, 7), (2, 1, 2, 99)]:
            with self.assertRaises(ValueError):
                edited(data, ("a.cs", *place), "!=")

    def test_check_both_rounds_and_report_distinct_discovery_ids(self):
        outcomes = dict(passed=5, skipped=1, failed=0, flaky=0, timedOut=0, unknown=0, unstarted=0, interrupted=0)
        files = {"testFiles": {"tests.cs": {"tests": [{"id": "one"}, {"id": "two"}]}}}
        self.assertEqual(counts_of_tests([outcomes, outcomes], files)["strykerTestIds"], 2)
        with self.assertRaisesRegex(ValueError, "changed"):
            counts_of_tests([outcomes, dict(outcomes, passed=4)], files)
        with self.assertRaisesRegex(ValueError, "unsuccessful"):
            counts_of_tests([dict(outcomes, failed=1)] * 2, files)
        with self.assertRaisesRegex(ValueError, "discovered no tests"):
            counts_of_tests([outcomes, outcomes], {"testFiles": {}})

    def test_require_the_whole_suite_and_a_test_failure_for_a_kill(self):
        expected = {"passed": 87, "skipped": 0}
        good = b"Passed!  - Failed:     0, Passed:    87, Skipped:     0, Total:    87, Duration: 8 s"
        bad = (b"\x1b[31mTest run summary: Failed!\n\x1b[m  total: 87\n  failed: 1\n"
               b"\x1b[32m  succeeded: 86\n\x1b[m  skipped: 0\n")
        self.assertEqual(replay(0, good, expected), "survived")
        self.assertEqual(replay(2, bad, expected), "killed")
        self.assertEqual(replay(1, b"x.cs: error CS1234: failed", expected), "does not compile")
        for code, text in [(1, good), (0, bad), (2, b"host exited"), (0, good + b"\n" + good),
                           (0, good.replace(b"87", b"86")), (2, bad.replace(b"86", b"84"))]:
            with self.assertRaises(ValueError):
                replay(code, text, expected)
