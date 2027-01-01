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
            tests = dict(passed=5, skipped=1, todo=0, failed=0, timedOut=0, unknown=0, flaky=0, unstarted=0, interrupted=0)
            measured = dict(run=run, valid=True, stale=False, testExitCode=0, tests=6, testOutcomes=tests,
                            measurement={"evidenceCorruptions": 0})
            summary = dict(mutants=1, killed=0, survived=0, noCoverage=0, timeout=0, equivalent=0,
                           unviable=0, unplaceable=0, error=0, notRun={}, commandExitCode=0)
            summary[status] = 1
            survivors = dict(total=summary["survived"], shown=[{"id": "edit"}] if status == "survived" else [])
            timing = dict(project="sample", threads=2)
            records = {
                "summary": {"ok": True, "command": "coverage.summary", "data": measured},
                "supercov": dict(timing, scenario="supercov", measureMs=10, strongMs=20),
                "pit": dict(timing, scenario="pit", ms=90),
                "supercov-pit": dict(run=run, pit=1, supercov=1, matched=1, agree=number - 1, notCompared={},
                                      onlyPit={"total": 0}, onlySupercov={"total": 0},
                                      soundnessViolations={"total": 2 - number}),
                "supercov-strong": dict(run=run, mutantSet="pitest@1.17.1", summary=summary, survivors=survivors),
                "strong-mutation": dict(run=run, mutantSet="pitest@1.17.1", mutants={"edit": {"status": status}}),
            }
            (pair / "pit.log").write_text(
                '>> Generated 1 mutations Killed 1 (100%)\n>> Mutations with no coverage 0. Test strength 100%\n')
            (pair / "pit.xml").write_text(
                '<mutations><mutation detected="true" status="KILLED" numberOfTestsRun="1">'
                '<killingTest>A.test</killingTest><mutatedClass>A</mutatedClass>'
                '<mutatedMethod>f</mutatedMethod><methodDescription>()V</methodDescription>'
                '<mutator>B</mutator><indexes><index>1</index></indexes></mutation></mutations>')
            for name, value in records.items():
                (pair / (name + ".json")).write_text(json.dumps(value))

    def test_reports_pit_changes_separately(self):
        path = self.root / "rounds/1/pit.xml"
        path.write_text(path.read_text().replace("KILLED", "TIMED_OUT").replace("A.test", ""))
        report, _ = check(self.root, "sample", 2, True)
        self.assertEqual(report["pitChanged"], {"A f ()V B 1": ["TIMED_OUT", "KILLED"]})
        self.assertEqual(report["changed"], {"edit": ["survived", "killed"]})
        self.assertEqual(report["rounds"][0]["pitStatuses"], {"TIMED_OUT": 1})
        self.assertEqual(report["rounds"][1]["pitStatuses"], {"KILLED": 1})

    def test_includes_bytecode_without_source_locations_and_sums_modules(self):
        pair = self.root / "rounds/1"
        path = pair / "pit.xml"
        body = path.read_text()[len("<mutations>"):-len("</mutations>")]
        extra = body.replace("KILLED", "MEMORY_ERROR").replace("A.test", "").replace(">1<", ">2<")
        path.write_text("<mutations>" + body + extra + "</mutations>")
        log = pair / "pit.log"
        log.write_text(log.read_text() * 2)
        report, _ = check(self.root, "sample", 1, True)
        self.assertEqual(report["rounds"][0]["pitStatuses"], {"KILLED": 1, "MEMORY_ERROR": 1})
        self.assertEqual(report["rounds"][0]["matched"], 1)
        path.write_text("<mutations>" + body + "</mutations>")
        with self.assertRaisesRegex(ValueError, "PIT statistics"):
            check(self.root, "sample", 1, True)

    def test_keeps_undetected_verdicts_separate(self):
        pair = self.root / "rounds/1"
        path = pair / "pit.xml"
        xml = path.read_text().replace('detected="true"', 'detected="false"')
        for status, uncovered in (("SURVIVED", 0), ("NO_COVERAGE", 1)):
            path.write_text(xml.replace("KILLED", status).replace("A.test", ""))
            (pair / "pit.log").write_text(
                f">> Generated 1 mutations Killed 0 (0%)\n>> Mutations with no coverage {uncovered}.\n")
            report, _ = check(self.root, "sample", 1, True)
            self.assertEqual(report["rounds"][0]["pitStatuses"], {status: 1})

    def test_requires_completed_pit_verdicts(self):
        path = self.root / "rounds/1/pit.xml"
        xml = path.read_text()
        for status in ("NOT_STARTED", "STARTED", "RUN_ERROR", "NON_VIABLE", "UNKNOWN"):
            with self.subTest(status=status), self.assertRaisesRegex(ValueError, "PIT status"):
                path.write_text(xml.replace("KILLED", status))
                check(self.root, "sample", 1, True)

    def test_checks_detection_on_each_mutant(self):
        path = self.root / "rounds/1/pit.xml"
        path.write_text(path.read_text().replace('detected="true"', 'detected="false"'))
        with self.assertRaisesRegex(ValueError, "PIT detection"):
            check(self.root, "sample", 1, True)

    def test_pit_can_report_a_failed_provider_before_any_test_starts(self):
        path = self.root / "rounds/1/pit.xml"
        xml = path.read_text().replace('numberOfTestsRun="1"', 'numberOfTestsRun="0"')
        path.write_text(xml)
        check(self.root, "sample", 1, True)
        path.write_text(xml.replace("A.test", " "))
        with self.assertRaisesRegex(ValueError, "PIT killing test"):
            check(self.root, "sample", 1, True)

    def test_rejects_duplicate_json_verdicts(self):
        path = self.root / "rounds/1/strong-mutation.json"
        path.write_text(path.read_text().replace('"edit":', '"edit": {"status":"killed"}, "edit":'))
        with self.assertRaisesRegex(ValueError, "duplicate JSON key edit"):
            check(self.root, "sample", 1, False)

    def test_verifies_the_test_total_even_in_a_single_round(self):
        path = self.root / "rounds/1/summary.json"
        original = json.loads(path.read_text())
        for key, value in [("tests", 5), ("testOutcomes", {**original["data"]["testOutcomes"], "skipped": True})]:
            path.write_text(json.dumps({**original, "data": {**original["data"], key: value}}))
            with self.assertRaisesRegex(ValueError, "test totals"):
                check(self.root, "sample", 1, False)

    def test_checks_the_mutant_set_and_survivor_sample(self):
        path = self.root / "rounds/1/supercov-strong.json"
        original = json.loads(path.read_text())
        for field, value, reason in [
            ("mutantSet", "other", "mutant set"),
            ("survivors", {"total": 0, "shown": []}, "survivor list"),
            ("survivors", {"total": 1, "shown": [{"id": "unknown"}]}, "survivor list"),
            ("survivors", {"total": 1, "shown": [{"id": "edit"}] * 2}, "survivor list"),
        ]:
            path.write_text(json.dumps({**original, field: value}))
            with self.subTest(value=value), self.assertRaisesRegex(ValueError, reason):
                check(self.root, "sample", 1, True)
        # A summary need not display every survivor.
        original["survivors"]["shown"] = []
        path.write_text(json.dumps(original))
        check(self.root, "sample", 1, True)

    def test_checks_xml_against_pit_statistics_even_when_the_join_balances(self):
        path = self.root / "rounds/1/pit.log"
        log = path.read_text()
        for text in ("", log.splitlines()[0], log.replace("Generated 1", "Generated 2"),
                     log.replace("Killed 1", "Killed 0"), log.replace("coverage 0", "coverage 1")):
            with self.subTest(text=text), self.assertRaisesRegex(ValueError, "PIT statistics"):
                path.write_text(text)
                check(self.root, "sample", 1, True)

    def test_checks_pit_identity_across_rounds(self):
        path = self.root / "rounds/2/pit.xml"
        path.write_text(path.read_text().replace("()V", "(I)V"))
        with self.assertRaisesRegex(ValueError, "PIT mutation set changed"):
            check(self.root, "sample", 2, True)

    def test_rejects_duplicate_pit_entry(self):
        path = self.root / "rounds/1/pit.xml"
        body = path.read_text()[len("<mutations>"):-len("</mutations>")]
        path.write_text("<mutations>" + body * 2 + "</mutations>")
        with self.assertRaisesRegex(ValueError, "duplicate PIT mutant"):
            check(self.root, "sample", 2, True)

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
