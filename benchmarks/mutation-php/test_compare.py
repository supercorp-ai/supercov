import unittest
from unittest.mock import patch

from compare import changed, indexed, infection, join, program, supercov, tests, timings


class Compare(unittest.TestCase):
    def test_equal_totals_can_hide_two_changed_detections_on_one_line(self):
        a = program("f", "Plus", b"1-2+3")
        b = program("f", "Plus", b"1+2-3")
        ours = {"a": (a, "killed"), "b": (b, "survived")}
        theirs = {"1": (b, "killed"), "2": (a, "escaped")}
        report = join(ours, theirs)
        self.assertEqual((report["joined"], report["agree"]), (2, 0))
        self.assertEqual({row["id"] for row in report["disagreements"]}, {"a", "b"})

    def test_no_guessing_from_duplicate_programs_or_similar_text(self):
        a = program("f", "Plus", b"1-2")
        b = program("f", "Plus", b"1 - 2")
        theirs = {"1": (a, "killed")}
        self.assertEqual(join({"a": (b, "killed")}, theirs)["unique"], 0)
        report = join({"a": (a, "killed"), "b": (a, "killed")}, theirs)
        self.assertEqual((report["unique"], report["ambiguous"]), (0, 1))

    def test_coverage_timeout_and_invalid_code_are_separate(self):
        for a, b in [("no-coverage", "escaped"), ("timeout", "timeouted"),
                     ("killed", "syntaxErrors"), ("killed", "errored")]:
            result = join({"a": ("edit", a)}, {"1": ("edit", b)})
            self.assertEqual(result["joined"], 0)
            self.assertEqual(result["unjudged"], {f"{a} / {b}": 1})

    def test_repeated_edits_keep_the_same_bytes_and_ids(self):
        base = {"a": ("edit", "killed")}
        for other in ({"b": ("edit", "killed")}, {"a": ("other", "killed")}):
            with self.assertRaises(ValueError):
                changed([base, other])
        self.assertEqual(changed([base, {"a": ("edit", "survived")}]), {"a": ["killed", "survived"]})
        with self.assertRaises(ValueError):
            indexed([{"id": "a"}, {"id": "a"}])

    @patch("compare.source", return_value="é+1".encode())
    def test_uses_byte_offsets_and_checks_the_command_summary(self, _):
        entry = dict(file="f", mutator="Plus", id="a", strong={"status": "killed"})
        edits = {"a": dict(file="f", mutator="Plus", start=2, end=3, text="-")}
        summary = dict(mutants=1, ran=1, killed=1, timeout=0, survived=0, noCoverage=0, commandExitCode=0)
        self.assertEqual(supercov([entry], edits, summary)["a"][0], program("f", "Plus", "é-1".encode()))
        with self.assertRaises(ValueError):
            supercov([entry], edits, dict(summary, ran=0))

    @patch("compare.source", return_value=b"source")
    def test_infection_must_have_the_same_original_and_counts(self, _):
        entry = dict(id="1", mutator=dict(originalFilePath="/tmp/repo/src/f", mutatorName="Plus",
                                         originalSourceCode="source", mutatedSourceCode="changed"))
        report = dict(escaped=[entry], timeouted=[], killed=[], killedByStaticAnalysis=[], errored=[],
                      syntaxErrors=[], uncovered=[], ignored=[], stats=dict(totalMutantsCount=1, escapedCount=1,
                      skippedCount=0, timeOutCount=0, killedCount=0, killedByStaticAnalysisCount=0,
                      errorCount=0, syntaxErrorCount=0, notCoveredCount=0, ignoredCount=0))
        self.assertEqual(infection("repo", report)["1"][0], program("src/f", "Plus", b"changed"))
        with self.assertRaises(ValueError):
            infection("repo", dict(report, escaped=[]))
        entry["mutator"]["originalSourceCode"] = "different"
        with self.assertRaises(ValueError):
            infection("repo", report)

    def test_bad_exit_or_partial_timing_fails(self):
        records = [dict(tool=tool, step=step, round=0, exit=0, seconds=2)
                   for tool in ("supercov", "infection") for step in ("coverage", "mutants")]
        self.assertEqual(timings(records, "infection", 1)["supercov"]["median"], 4)
        for trial in (records[:-1], records * 2, [dict(records[0], exit=1), *records[1:]]):
            with self.assertRaises(ValueError):
                timings(trial, "infection", 1)

    def test_test_totals(self):
        for log in ("OK (4 tests, 8 assertions)", "Tests: 4, Assertions: 8",
                    "Tests:   1 skipped, 3 passed (8 assertions)"):
            self.assertEqual(tests(log), 4)
        with self.assertRaises(ValueError):
            tests("interrupted")
