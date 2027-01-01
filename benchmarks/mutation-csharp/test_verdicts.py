import io
import json
import unittest

from export import read_edits
from verdicts import (
    COMMENT, compare, edited, in_directory, replay, selected_results, stryker_rows, test_counts as counts_of_tests,
    trx_cases, verdicts,
)


ID = "Foo.cs:1:4-1:8:BooleanLiteral:false"
PLACE = ("Foo.cs", 1, 4, 1, 8)
EDITS = {ID: {("true", "false")}}
OTHER = [(PLACE, "true", "false", "Killed", "Boolean")]


class Verdicts(unittest.TestCase):
    def test_select_whole_files_only_in_the_requested_directory(self):
        rows = [
            {"file": "src/Web/Z.cs", "id": "a", "strong": {"status": "no-coverage"}},
            {"file": "src/Web/Z.cs", "id": "b", "strong": {"status": "timeout"}},
            {"file": "src/Web/More/A.cs", "id": "c", "strong": {"status": "error"}},
            {"file": "src/WebApi/Z.cs", "id": "d"},
        ]
        listed = b"\n".join(json.dumps(r).encode() for r in rows)
        files, ids = in_directory(listed, "src/Web/")
        self.assertEqual(files, ["src/Web/More/A.cs", "src/Web/Z.cs"])
        self.assertEqual(ids, {"a", "b", "c"})
        result = selected_results(listed, "src/Web/", ids)
        self.assertEqual(verdicts(result), {"a": "no-coverage", "b": "timeout", "c": "error"})
        with self.assertRaisesRegex(ValueError, "no mutants"):
            in_directory(listed, "src/Missing/")
        with self.assertRaisesRegex(ValueError, "duplicate mutant"):
            in_directory(listed + b"\n" + listed, "src/Web/")
        with self.assertRaisesRegex(ValueError, "missing result"):
            selected_results(listed, "src/WebApi/", {"d"})
        for other in (ids - {"c"}, ids | {"d"}):
            with self.assertRaisesRegex(ValueError, "selection changed"):
                selected_results(listed, "src/Web/", other)

    def test_only_repeat_differs(self):
        counts, pairs, ambiguous, conflicts = compare({ID: "killed"}, {ID: "survived"}, OTHER, EDITS)
        self.assertEqual([{"judgedByBoth": 1, "same": n, "inconclusive": []} for n in (1, 0)], counts)
        self.assertEqual(0, ambiguous)
        self.assertEqual([dict(pairs[0], disagreedIn={"again": "survived"})], conflicts)

    def test_replay_once_when_both_differ(self):
        rows = {ID: "survived"}
        _, _, _, conflicts = compare(rows, rows, OTHER, EDITS)
        self.assertEqual([row["disagreedIn"] for row in conflicts], [{"first": "survived", "again": "survived"}])

    def test_one_candidate_at_same_position_still_requires_exact_original_and_replacement(self):
        rows = {ID: "killed"}
        for change in (("x", "false"), ("true", "false "), ("true", "!(true)")):
            with self.assertRaisesRegex(ValueError, "no shared"):
                compare(rows, rows, OTHER, {ID: {change}})
        # The display label is only an identifier, even when it looks like source.
        rows = {"Foo.cs:1:4-1:8:Other:negated": "killed"}
        counts, _, _, _ = compare(rows, rows, OTHER, dict.fromkeys(rows, EDITS[ID]))
        self.assertEqual(counts[0]["same"], 1)

    def test_do_not_guess_between_duplicate_edits(self):
        key = "Foo.cs:1:4-1:8:Other:negated"
        rows = {ID: "killed", key: "killed"}
        with self.assertRaisesRegex(ValueError, "no shared"):
            compare(rows, rows, OTHER, dict.fromkeys(rows, EDITS[ID]))
        rows = {ID: "killed"}
        alias = (PLACE, "true", "false", "Killed", "Other")
        with self.assertRaisesRegex(ValueError, "no shared"):
            compare(rows, rows, [*OTHER, alias], EDITS)
        _, pairs, _, _ = compare(rows, rows, [*OTHER, (PLACE, "true", "false", "Ignored", "Other")], EDITS)
        self.assertEqual(len(pairs), 1)

    def test_one_id_can_have_different_edits_across_frameworks(self):
        def row(framework, replacement):
            return json.dumps(dict(id=ID, original="true", replacement=replacement,
                                   project="a.csproj", framework=framework)).encode() + b"\n"

        first = row("net10.0", "false")
        self.assertEqual(read_edits(first + row("netstandard2.0", "false")), EDITS)
        edits = read_edits(first + row("netstandard2.0", "!(true)"))
        with self.assertRaisesRegex(ValueError, "no shared"):
            compare({ID: "killed"}, {ID: "killed"}, OTHER, edits)
        with self.assertRaisesRegex(ValueError, "within one build"):
            read_edits(first + row("net10.0", "!(true)"))
        with self.assertRaisesRegex(ValueError, "no C# edits"):
            read_edits(b"")

    def test_unjudged_edits_are_reported_but_never_counted_as_agreement_or_replayed(self):
        key = "Foo.cs:1:4-1:8:Other:negated"
        for status, other in [("timeout", "Killed"), ("killed", "Timeout"), ("survived", "NoCoverage"),
                              ("not-infected", "Survived"), ("no-coverage", "Killed"), ("killed", "CompileError")]:
            rows = {ID: "killed", key: status}
            theirs = [*OTHER, (PLACE, "true", "!(true)", other, "Other")]
            counts, pairs, _, conflicts = compare(rows, rows, theirs, {**EDITS, key: {("true", "!(true)")}})
            self.assertEqual(len(pairs), 2)
            self.assertEqual(conflicts, [])
            self.assertEqual(counts, [dict(judgedByBoth=1, same=1, inconclusive=[
                dict(supercov=status, stryker=other, count=1)])] * 2)

    def test_strong_outcome_takes_precedence_over_the_weak_result(self):
        row = dict(id=ID, status="infected", strong={"status": "survived"})
        self.assertEqual(verdicts(json.dumps(row).encode()), {ID: "survived"})

    def test_incomplete_or_duplicate_reports_fail(self):
        one = {ID: "killed"}
        row = b'{"id":"a","status":"killed"}\n'
        for data in (b"", row * 2):
            with self.assertRaises(ValueError):
                verdicts(data)
        for again, theirs in (({}, OTHER), (one, OTHER * 2), ({ID: "unviable"}, OTHER)):
            with self.assertRaises(ValueError):
                compare(one, again, theirs, EDITS)
        with self.assertRaisesRegex(ValueError, "missing compiler edits"):
            compare(one, one, OTHER, {})

    def test_locations_skip_only_added_comments(self):
        at = {"start": {"line": 5, "column": 4}, "end": {"line": 6, "column": 10}}
        mutant = dict(location=at, mutatorName="Statement", replacement=";", status="Killed")
        entry = dict(source=f"  {COMMENT}\n[A]\n\t{COMMENT}\r\n[B]\nabcstart\r\n1234567890", mutants=[mutant])
        mapped, = stryker_rows("a.cs", entry, True)
        self.assertEqual(mapped[0], ("a.cs", 3, 4, 4, 10))
        self.assertEqual(mapped[1], "start\r\n123456789")
        unchanged, = stryker_rows("a.cs", entry, False)
        self.assertEqual(unchanged[0], ("a.cs", 5, 4, 6, 10))
        at["start"]["line"] = 3
        with self.assertRaisesRegex(ValueError, "benchmark comment"):
            list(stryker_rows("a.cs", entry, True))

    def test_replay_preserves_bom_and_crlf_and_uses_utf16_columns(self):
        data = '\ufeff// C#\r\n"🌱" == x;\r\n'.encode()
        self.assertEqual(edited(data, ("a.cs", 2, 6, 2, 8), "==", "!="), data.replace(b"==", b"!="))
        self.assertEqual(edited(b"a\nb", ("a.cs", 1, 1, 2, 2), "a\nb", "c"), b"c")
        with self.assertRaisesRegex(ValueError, "source differs"):
            edited(data, ("a.cs", 2, 6, 2, 8), "<=", "!=")
        for place in [(0, 1, 1, 1), (2, 6, 2, 6), (2, 3, 2, 7), (2, 1, 2, 99)]:
            with self.assertRaises(ValueError):
                edited(data, ("a.cs", *place), "==", "!=")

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

    def test_vstest_counts_explicit_skips_and_keeps_case_identities(self):
        def trx(status="Passed", key="x", skip="NotExecuted"):
            return io.StringIO(f"""
                <TestRun xmlns="urn:tests"><Results>
                <UnitTestResult testName="case" testId="{key}" outcome="{status}" />
                <UnitTestResult testName="explicit" testId="y" outcome="{skip}" />
                </Results></TestRun>""")

        expected = dict(passed=1, skipped=1)
        good = b"Passed!  - Failed: 0, Passed: 1, Skipped: 0, Total: 1"
        bad = b"Failed!  - Failed: 1, Passed: 0, Skipped: 0, Total: 1"
        control, _ = trx_cases(trx())
        self.assertEqual(replay(0, good, expected, trx()), "survived")
        self.assertEqual(replay(1, bad, expected, trx("Failed"), control), "killed")
        with self.assertRaisesRegex(ValueError, "different cases"):
            replay(0, good, expected, trx(key="z"), control)
        with self.assertRaisesRegex(ValueError, "contradicts"):
            replay(1, bad, expected, trx())
        with self.assertRaisesRegex(ValueError, "unexpected plain"):
            replay(0, good, dict(passed=1, skipped=0), trx())
        with self.assertRaisesRegex(ValueError, "unresolved"):
            replay(0, good, expected, trx(skip="Timeout"))
        with self.assertRaisesRegex(ValueError, "empty VSTest"):
            replay(0, good, expected, io.StringIO("<TestRun/>"))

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
