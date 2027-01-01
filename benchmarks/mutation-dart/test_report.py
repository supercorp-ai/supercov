import json
from pathlib import Path
import tempfile
import unittest

from report import check_commands, measured_command, check_baseline, check_edit, compare, measured_tests, read_roster, read_stage, check_totals, report

BASELINE = dict(testFiles=["test/request_test.dart"], failures=[], excludedTestFiles={})
LOG = "[supercov] Dart coverage: 12 test(s) across 3 source file(s)\n"
FILE = "lib/src/request.dart"
REFERENCE = dict(file=FILE, line=63, column=35, original="_onHijack != null",
                 operator="equality", description="!= → ==", status="killed")
CANDIDATE = dict(file=FILE, span={"start": [63, 25], "end": [63, 42]}, mutator="EqualityOperator",
                 id=f"{FILE}:63:25-63:42:EqualityOperator:==", original="_onHijack != null", strong={"status": "timeout"})


class ReportTest(unittest.TestCase):
    def test_rejects_an_incomplete_baseline_even_when_mutant_exits_successfully(self):
        check_baseline({"baseline": BASELINE})
        for row in [{}, dict(baseline={}), dict(baseline=dict(BASELINE, testFiles=[])),
                    dict(baseline=dict(BASELINE, failures=[dict(preExisting=True)])),
                    dict(baseline=dict(BASELINE, excludedTestFiles={"test/a.dart": "failed"}))]:
            with self.subTest(row=row), self.assertRaisesRegex(ValueError, "baseline"):
                check_baseline(row)

    def test_test_command_comes_from_the_actual_measurement(self):
        clean = "[supercov] measuring first (no run yet): flutter test --no-pub\n"
        edit = clean.replace("no run yet", "the checkout changed since the latest run")
        self.assertEqual(measured_command(clean + LOG), "flutter test --no-pub")
        self.assertEqual(measured_command(edit), "flutter test --no-pub")
        self.assertEqual(measured_command(clean.replace("flutter test --no-pub", "dart test")), "dart test")
        for log in ["", LOG, clean * 2, clean.replace("--no-pub", "test/single.dart")]:
            with self.assertRaisesRegex(ValueError, "test command"):
                measured_command(log)

    def test_full_baseline_and_selected_files_are_checked_separately(self):
        files = ["test/request_test.dart", "test/other_test.dart"]
        tests = dict(testFiles=files, runner="flutter")
        rows = [tests.copy() for _ in range(4)]
        check_commands(rows, "flutter test --no-pub", "flutter test --no-pub", files, files[:1])
        for clean, edit in [(files[:1], files[:1]), (files, ["test/unknown_test.dart"]),
                            (files + files[:1], files), (files, files * 2)]:
            with self.assertRaisesRegex(ValueError, "test files"):
                check_commands(rows, "flutter test --no-pub", "flutter test --no-pub", clean, edit)
        for malformed in [{}, dict(tests, runner="dart"), dict(tests, testFiles=files[:1])]:
            with self.assertRaises(ValueError):
                check_commands([malformed, *rows[1:]], "flutter test --no-pub", "flutter test --no-pub", files, files)
        with self.assertRaises(ValueError):
            check_commands(rows, "dart test", "dart test", files, files)
        with self.assertRaises(ValueError):
            check_commands(rows, "flutter test --no-pub", "dart test", files, files)

    def test_old_logs_keep_the_actual_command_visible(self):
        old = [{} for _ in range(4)]
        files = ["test/a_test.dart"]
        note = check_commands(old, "dart test", "dart test", files, files)
        self.assertIn("dart test", note)
        self.assertIn("flutter test", note)
        with self.assertRaises(ValueError):
            check_commands(old, "dart test", "flutter test --no-pub", files, files)

    def test_only_one_completed_measurement_counts(self):
        self.assertEqual(measured_tests("start\n" + LOG), 12)
        for log in ["", LOG.replace("12", "0"), LOG * 2]:
            with self.subTest(log=log), self.assertRaisesRegex(ValueError, "test count"):
                measured_tests(log)

    def test_comment_edit_repeats_each_tools_own_mutations(self):
        change = dict(REFERENCE, key="op1")
        edit = dict(mutant=[change], supercov=[CANDIDATE], tests=12)
        clean = dict(edit, mutant=[dict(change, key="other", file="other.dart"), change])
        check_edit(clean, edit, FILE)
        for changed in [dict(tests=11), dict(mutant=[dict(change, key="op2")]),
                        dict(mutant=[change, change]), dict(mutant=[REFERENCE]),
                        dict(supercov=[dict(CANDIDATE, id="other")]), dict(supercov=[])]:
            with self.subTest(changed=changed), self.assertRaises(ValueError):
                check_edit(clean, dict(edit, **changed), FILE)

    def test_same_size_cannot_hide_a_changed_test_or_outcome(self):
        stage = dict(mutant=[dict(REFERENCE, key="op1")], supercov=[CANDIDATE], tests=2)
        clean = dict(stage, roster={"one": "passed", "two": "skipped"})
        check_edit(clean, dict(stage, roster={"two": "skipped", "one": "passed"}), FILE)
        for roster in [None, {"one": "passed", "three": "skipped"}, {"one": "skipped", "two": "passed"}]:
            with self.subTest(roster=roster), self.assertRaisesRegex(ValueError, "names or outcomes"):
                check_edit(clean, dict(stage, roster=roster), FILE)

    def test_measured_roster_is_complete_and_belongs_to_this_run(self):
        timing = dict(testRoster=1, testFiles=["test/a.dart"])
        a = ["test/a.dart", "one", "passed"]
        b = ["test/a.dart", "two", "skipped"]
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder, "tests.json")
            self.assertIsNone(read_roster(path, {}, None, 2, []))
            with self.assertRaisesRegex(ValueError, "missing"):
                read_roster(path, timing, "run", 2, [])
            for data in [dict(run="other", tests=[a, b]), dict(run="run", tests=[a]),
                         dict(run="run", tests=[a, a]), dict(run="run", tests=[a, []]),
                         dict(run="run", tests=[a, ["test/a.dart", "two", "failed"]]),
                         dict(run="run", tests=[a, ["test/b.dart", "two", "skipped"]])]:
                path.write_text(json.dumps(data))
                with self.subTest(data=data), self.assertRaises(ValueError):
                    read_roster(path, timing, "run", 2, [])
            path.write_text(json.dumps(dict(run="run", tests=[a, b])))
            with self.assertRaisesRegex(ValueError, "missing"):
                read_roster(path, {}, "run", 2, [])

    def test_only_a_passing_test_can_be_named_as_detecting_an_edit(self):
        file = "test/a.dart"
        timing = dict(testRoster=1, testFiles=[file])
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder, "tests.json")
            path.write_text(json.dumps(dict(run="run", tests=[
                [file, "one", "passed"], [file, "two", "skipped"]])))

            def read(status, name):
                mutant = dict(CANDIDATE, strong=dict(status=status, killedBy=name))
                return read_roster(path, timing, "run", 2, [mutant])

            expected = {"test/a.dart::one": "passed", "test/a.dart::two": "skipped"}
            self.assertEqual(read("killed", "test/a.dart::one"), expected)
            # A test file can fail to load before individual tests start.
            self.assertEqual(read("killed", None), expected)
            for status, name in [("killed", "test/a.dart::two"), ("killed", "test/b.dart::one"),
                                 ("timeout", "test/a.dart::one"), ("survived", "test/a.dart::one")]:
                with self.subTest(status=status, name=name), self.assertRaisesRegex(ValueError, "invalid detection"):
                    read(status, name)

    def test_operator_inside_the_expression(self):
        for status, verdict in [("killed", "agree"), ("survived", "different"), ("invalid", "undecided")]:
            result = compare([dict(REFERENCE, status=status)], [CANDIDATE])
            self.assertEqual(result["pairs"][0]["verdict"], verdict)

    def test_hex_integer_keeps_its_spelling_in_the_original(self):
        ref = dict(REFERENCE, column=25, original="0x80", operator="number-literal", description="128 → 129")
        candidate = dict(CANDIDATE, original="0x80", mutator="NumberLiteral", id="a:0x81")
        self.assertEqual(len(compare([ref], [candidate])["pairs"]), 1)
        for changes in [dict(original="128"), dict(id="a:0x82"), dict(id="a:129.0")]:
            self.assertFalse(compare([ref], [dict(candidate, **changes)])["pairs"])

    def test_unrelated_or_ambiguous_pairs_are_unmatched(self):
        for changes in [dict(file="other"), dict(column=42), dict(description="== → !="),
                        dict(operator="logical"), dict(original="a != null")]:
            result = compare([dict(REFERENCE, **changes)], [CANDIDATE])
            self.assertFalse(result["pairs"])
        for refs, candidates in [([REFERENCE] * 2, [CANDIDATE]), ([REFERENCE], [CANDIDATE] * 2)]:
            result = compare(refs, candidates)
            self.assertFalse(result["pairs"])
            self.assertEqual(result["mutantOnly"], refs)
            self.assertEqual(result["supercovOnly"], candidates)

    def test_exported_verdicts_match_the_totals_even_when_some_were_reused(self):
        check_totals("Supercov", dict(ran=1, killed=2, noCoverage=1), ["killed", "killed", "no-coverage"])
        check_totals("mutant", dict(killedByGolden=1, invalid=1), ["killedByGolden", "invalid"])
        for tool, summary, statuses in [
                ("Supercov", dict(killed=1), ["timeout"]),
                ("mutant", dict(noTests=1), ["noCoverage"]),
                ("mutant", dict(killed=1, invalid=1), ["killed"]),
                ("Supercov", dict(other=1), ["other"])]:
            with self.subTest(tool=tool, summary=summary), self.assertRaisesRegex(ValueError, "summary"):
                check_totals(tool, summary, statuses)

    def test_edit_uses_only_the_named_file_and_checks_the_strong_count(self):
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder)
            times = [dict(stage="edit", tool=tool, file=FILE, seconds=2) for tool in ("supercov", "mutant")]
            (out / "edit-mutant").mkdir()
            (out / "edit-mutant" / "report.json").write_text(json.dumps(
                dict(baseline=BASELINE, summary=dict(total=1, killed=1), mutants=[dict(REFERENCE, key="op1")])))
            (out / "edit-supercov.log").write_text(LOG)
            (out / "edit-supercov.jsonl").write_text(json.dumps(CANDIDATE) + "\n" + json.dumps(dict(file="other", strong=None)))
            for count in (1, 2):
                summary = dict(mutants=count, commandExitCode=1, timeout=1, error=0, notRun={})
                (out / "edit-supercov.stdout").write_text(json.dumps(dict(summary=summary)))
                if count == 1:
                    line, _ = read_stage(out, "edit", times)
                    self.assertIn("1.00×", line)
                    # A kill and timeout both detect a change but are not identical.
                    self.assertIn("| 1 | 1 | 0 | 1 | 0 | 0 | 0 / 0 |", line)
                else:
                    with self.assertRaises(ValueError):
                        read_stage(out, "edit", times)

    def test_report_requires_the_roster_for_the_measured_run(self):
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder)
            times = [dict(stage="clean", tool="mutant", file=None, seconds=2),
                     dict(stage="clean", tool="supercov", file=None, seconds=1,
                          testRoster=1, testFiles=["test/request_test.dart"])]
            (out / "clean-supercov.log").write_text(LOG.replace("12", "1"))
            (out / "clean-supercov.stdout").write_text(json.dumps(dict(
                run="original", summary=dict(mutants=1, timeout=1, error=0, notRun={}))))
            (out / "clean-supercov.jsonl").write_text(json.dumps(CANDIDATE))
            (out / "clean-mutant").mkdir()
            (out / "clean-mutant/report.json").write_text(json.dumps(dict(
                baseline=BASELINE, summary=dict(total=1, killed=1), mutants=[dict(REFERENCE, key="op1")])))
            path = out / "clean-supercov-tests.json"
            tests = [["test/request_test.dart", "works", "passed"]]
            with self.assertRaisesRegex(ValueError, "missing"):
                read_stage(out, "clean", times)
            path.write_text(json.dumps(dict(run="another", tests=tests)))
            with self.assertRaisesRegex(ValueError, "another run"):
                read_stage(out, "clean", times)
            path.write_text(json.dumps(dict(run="original", tests=tests)))
            _, stage = read_stage(out, "clean", times)
            self.assertEqual(stage["roster"], {"test/request_test.dart::works": "passed"})

    def test_matching_verdicts_cannot_hide_a_dropped_baseline_file(self):
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder)
            times = [dict(stage="clean", tool=tool, file=None, seconds=2) for tool in ("supercov", "mutant")]
            (out / "clean-supercov.log").write_text(LOG)
            (out / "clean-supercov.stdout").write_text(json.dumps(dict(summary=dict(mutants=1, error=0, notRun={}))))
            (out / "clean-supercov.jsonl").write_text(json.dumps(dict(CANDIDATE, strong=dict(status="killed"))))
            (out / "clean-mutant").mkdir()
            path = out / "clean-mutant/report.json"
            baseline = dict(BASELINE, excludedTestFiles={"test/event.dart": "fails on baseline"})
            path.write_text(json.dumps(dict(baseline=baseline, summary=dict(total=1), mutants=[REFERENCE])))
            with self.assertRaisesRegex(ValueError, "baseline"):
                read_stage(out, "clean", times)
            for status in ("pending", "skipped"):
                path.write_text(json.dumps(dict(baseline=BASELINE, summary=dict(total=1),
                                                mutants=[dict(REFERENCE, key="op1", status=status)])))
                with self.assertRaisesRegex(ValueError, "incomplete"):
                    read_stage(out, "clean", times)

            for mutants in [[REFERENCE], [dict(REFERENCE, key="op1")] * 2]:
                path.write_text(json.dumps(dict(baseline=BASELINE, summary=dict(total=len(mutants)),
                                                mutants=mutants)))
                with self.assertRaisesRegex(ValueError, "incomplete"):
                    read_stage(out, "clean", times)

    def test_failed_or_missing_timing_cannot_be_ranked(self):
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder)
            row = dict(project="p", commit="a", exitCode=0, seconds=1, stage="clean", tool="supercov")
            for log in ["", (json.dumps(row) + "\n") * 4, (json.dumps(dict(row, exitCode=1)) + "\n") * 4]:
                (out / "times.jsonl").write_text(log)
                with self.assertRaises(ValueError):
                    report(out)


if __name__ == "__main__":
    unittest.main()
