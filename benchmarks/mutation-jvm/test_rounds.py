"""Regression cases for JVM benchmark pairs."""
import json
import tempfile
import unittest
from pathlib import Path

from rounds import check


class Rounds(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        for number, status in [(1, "survived"), (2, "killed")]:
            pair = self.root / "rounds" / str(number)
            pair.mkdir(parents=True)
            run = f"run_{number}"
            tests = dict(passed=5, skipped=1, failed=0, timedOut=0, unknown=0, flaky=0, unstarted=0, interrupted=0)
            measured = dict(run=run, valid=True, stale=False, testExitCode=0, testOutcomes=tests,
                            measurement={"evidenceCorruptions": 0})
            summary = dict(mutants=1, killed=0, survived=0, noCoverage=0, timeout=0, equivalent=0,
                           unviable=0, unplaceable=0, error=0, notRun={}, commandExitCode=0)
            summary[status] = 1
            timing = dict(project="sample", threads=2)
            records = {
                "summary": {"data": measured},
                "supercov": dict(timing, scenario="supercov", measureMs=10, strongMs=20),
                "pit": dict(timing, scenario="pit", ms=90),
                "supercov-pit": dict(run=run, pit=1, supercov=1, matched=1, agree=number - 1, notCompared={},
                                      onlyPit={"total": 0}, onlySupercov={"total": 0},
                                      soundnessViolations={"total": 2 - number}),
                "supercov-strong": dict(run=run, summary=summary),
                "strong-mutation": dict(run=run, mutants={"edit": {"status": status}}),
            }
            for name, value in records.items():
                (pair / (name + ".json")).write_text(json.dumps(value))

    def test_keeps_early_disputes_and_both_verdicts(self):
        report, times = check(self.root, "sample", 2, True)
        self.assertEqual(report["changed"], {"edit": ["survived", "killed"]})
        self.assertEqual([r["violations"] for r in report["rounds"]], [1, 0])
        self.assertEqual([t["round"] for t in times], [1, 1, 2, 2])

    def test_a_run_without_pit_has_no_comparison(self):
        for file in self.root.rglob("*pit.json"):
            file.unlink()
        report, times = check(self.root, "sample", 2, False)
        self.assertNotIn("matched", report["rounds"][0])
        self.assertEqual(len(times), 2)

    def test_rejects_an_earlier_rounds_join(self):
        second = self.root / "rounds/2/supercov-pit.json"
        second.write_bytes((self.root / "rounds/1/supercov-pit.json").read_bytes())
        with self.assertRaisesRegex(ValueError, "PIT comparison"):
            check(self.root, "sample", 2, True)

    def test_rejects_a_missing_verdict(self):
        first = self.root / "rounds/1/strong-mutation.json"
        first.write_text(json.dumps({"run": "run_1", "mutants": {}}))
        with self.assertRaisesRegex(ValueError, "incomplete mutation pass"):
            check(self.root, "sample", 2, True)

    def test_rejects_a_missing_test(self):
        second = self.root / "rounds/2/summary.json"
        data = json.loads(second.read_text())
        data["data"]["testOutcomes"]["passed"] -= 1
        second.write_text(json.dumps(data))
        with self.assertRaisesRegex(ValueError, "test outcomes changed"):
            check(self.root, "sample", 2, True)


if __name__ == "__main__":
    unittest.main()
