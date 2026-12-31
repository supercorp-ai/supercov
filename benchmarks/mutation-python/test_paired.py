import tempfile
import unittest
from pathlib import Path

from paired import check_round, disputed, edited, outcome, replay, unique, variable_test


class Paired(unittest.TestCase):
    def data(self):
        plan = {"mutant1": "a", "mutant2": "b"}
        base = dict(run="r", mutantSet="mutmut@3.8.1")
        a = dict(status="killed", tests=0, reason="exited at import")
        b = dict(status="survived", tests=1)
        return dict(
            plan=plan, mutmut={"mutant1": "killed", "mutant2": "survived"},
            strong=dict(**base, mutants={"a": a, "b": b}),
            exported={"a": dict(status="unknown", strong=dict(a, anchor="x")),
                      "b": dict(status="infected", strong=dict(b))},
            command=dict(**base, summary=dict(mutants=2, ran=2, commandExitCode=0, killed=1,
                                              timeout=0, noCoverage=0, survived=1, equivalent=0)),
            times={"mutmut": dict(mutants=2, tested=2, exit=0, seconds=1),
                   "supercov": dict(mutants=2, ran=2, measureExit=0, strongExit=0, seconds=2)},
        )

    def test_import_kill_has_zero_tests_and_counts_as_a_run(self):
        self.assertEqual(disputed([check_round(**self.data())])[0]["disputed"], [])

    def test_swapped_detections_keep_totals_but_dispute_both_edits_across_rounds(self):
        data = self.data()
        before = check_round(**data)
        data["mutmut"] = {"mutant1": "survived", "mutant2": "killed"}
        results = disputed([before, check_round(**data)])
        self.assertEqual([len(r["disputed"]) for r in results], [2, 2])
        self.assertTrue(all(c["detectionDiffers"] for c in results[1]["disputed"]))

    def test_contradiction_with_weak_evidence(self):
        data = self.data()
        data["exported"]["a"]["status"] = "not-infected"
        conflict, = disputed([check_round(**data)])[0]["disputed"]
        self.assertTrue(conflict["weakConflict"])

    def test_bad_controls_missing_or_duplicate_ids_and_stale_exports(self):
        data = self.data()
        with self.assertRaises(ValueError):
            unique([("a", 1), ("a", 2)])
        for field in ("mutmut", "exported"):
            with self.assertRaises(ValueError):
                check_round(**dict(data, **{field: {}}))
        data["times"]["supercov"]["strongExit"] = 1
        with self.assertRaisesRegex(ValueError, "command failed"):
            check_round(**data)
        data = self.data()
        data["exported"]["a"]["strong"]["status"] = "survived"
        with self.assertRaisesRegex(ValueError, "exported verdict"):
            check_round(**data)

    def test_multiline_edit_counts_characters(self):
        change = dict(start=[1, 3], end=[2, 2], text="7")
        self.assertEqual(edited("α🌍a\nbc", change), "α🌍7c")
        with self.assertRaises(ValueError):
            edited("ab", dict(change, end=[1, 4]))

    def test_pytest_errors_are_not_all_detections(self):
        self.assertEqual(outcome(4, "ERROR: bad option")[0], "inconclusive")
        self.assertEqual(outcome(4, "ImportError while loading conftest '/src'")[0], "import failure")
        self.assertEqual(outcome(1, "1 failed, 1 error")[0], "inconclusive")
        self.assertEqual(outcome(124, "1 failed")[0], "inconclusive")
        self.assertEqual(outcome(0, "1 passed, 1 skipped in 0.1s"), ("passed", ["1 passed", "1 skipped"]))

    def test_errors_need_a_named_failure_and_the_full_control_count(self):
        test = "tests/test_file.py::test_a"
        text = f"FAILED {test} - AssertionError\nERROR other\n1 failed, 2 passed, 1 error"
        self.assertEqual(outcome(1, text), ("failed with errors", ([test], 4)))
        for code, log in [(1, text.replace("1 failed", "2 failed")), (2, text), (1, "1 error")]:
            self.assertEqual(outcome(code, log)[0], "inconclusive")
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp).resolve()
            (src / "f.py").write_text("1")
            entries = {"a": dict(file="f.py", edit=dict(start=[1, 1], end=[1, 2], text="2"))}
            for name, count, ok in [(test, 4, True), (test, 3, False), ("other", 4, False)]:
                row = dict(id="a", supercov="killed", killedBy=name, weak="unknown")
                def run(label):
                    return ("passed", [f"{count} passed"]) if "control" in label else outcome(1, text)
                item, = replay(src, entries, [dict(disputed=[row])], run)
                self.assertEqual(item["supportsSupercov"], ok)

    def test_restore_even_on_exception_and_require_all_repetitions(self):
        data = self.data()
        data["mutmut"]["mutant1"] = "survived"
        reports = disputed([check_round(**data)])
        entry = dict(file="f.py", edit=dict(start=[1, 1], end=[1, 2], text="2"))
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp).resolve()
            target = src / "f.py"
            target.write_bytes(b"1")
            def run(label):
                if "control" in label:
                    self.assertEqual(target.read_bytes(), b"1")
                    return "passed", ["1 passed"]
                self.assertEqual(target.read_bytes(), b"2")
                return next(changes)
            changes = iter([])
            with self.assertRaises(StopIteration):
                replay(src, {"a": entry}, reports, run)
            self.assertEqual(target.read_bytes(), b"1")
            changes = iter([("failed", [])] * 3)
            self.assertTrue(replay(src, {"a": entry}, reports, run)[0]["supportsSupercov"])
            changes = iter([("failed", []), ("passed", ["1 passed"]), ("failed", [])])
            self.assertFalse(replay(src, {"a": entry}, reports, run)[0]["supportsSupercov"])

    def test_only_the_same_failure_in_pytest_can_explain_a_variable_detection(self):
        test = "tests/f.py::Test::test_choice"
        result = outcome(1, f"FAILED {test} - AssertionError\n1 failed, 2 passed")
        self.assertEqual(result, ("failed", [test]))
        observations = ["failed", "passed", "failed"]
        names = [result[1], result[1]]
        row = dict(supercov="killed", killedBy=test, weak="unknown")
        self.assertEqual(variable_test([row], observations, names), test)
        for changed in (dict(weak="equivalent"), dict(killedBy=None), dict(killedBy="other")):
            self.assertIsNone(variable_test([row, dict(row, **changed)], observations, names))
        self.assertIsNone(variable_test([row], observations, [[], [test]]))
        self.assertIsNone(variable_test([row], observations, [[test, "other"], [test]]))
        self.assertIsNone(variable_test([row], ["failed", "inconclusive", "failed"], names))
        self.assertIsNone(variable_test([row], ["passed"] * 3, []))

    def test_varying_timed_detection_uses_a_fixed_larger_direct_sample(self):
        rows = [dict(id="a", weak="unknown", supercov=status, killedBy=test)
                for status, test in [("survived", None), ("killed", "test_choice")]]
        reports = [{"disputed": [row]} for row in rows]
        entry = dict(file="f.py", edit=dict(start=[1, 1], end=[1, 2], text="2"))
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp).resolve()
            (src / "f.py").write_text("1")
            def run(label):
                if "control" in label or label == "edit-0-4":
                    return "passed", ["1 passed"]
                return "failed", ["test_choice"]
            item, = replay(src, {"a": entry}, reports, run)
            self.assertEqual(len(item["observations"]), 24)
            self.assertEqual(item["observations"].count("passed"), 1)
            self.assertFalse(item["supportsSupercov"])
            self.assertEqual(item["variableTest"], "test_choice")
            def always_fails(label):
                return ("passed", ["1 passed"]) if "control" in label else ("failed", ["test_choice"])
            item, = replay(src, {"a": entry}, reports, always_fails)
            self.assertEqual(item["observations"], ["failed"] * 24)
            self.assertFalse(item["supportsSupercov"])
            self.assertIsNone(item["variableTest"])
