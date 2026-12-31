import unittest

from verdicts import (Source, compare_round, repeated, shared_changes, snapshot, test_totals as count_tests,
                      verify_coverage, verify_shared, verify_sources, verify_tests)


class SwiftVerdicts(unittest.TestCase):
    def setUp(self):
        self.muter = {
            "location": {"start": {"line": 6, "column": 7}, "end": {"line": 6, "column": 11}},
            "replacement": "false",
            "mutatorName": "SwapBooleanLiteral",
            "status": "Survived",
        }
        source = "\n\n// muter:disable next-line Comment\n\n\nlet a=true"
        self.report = {"files": {"a.swift": {"source": source, "mutants": [self.muter]}}}
        self.row = {
            "id": "a.swift:5:7-5:11:SwapBooleanLiteral:false",
            "file": "a.swift", "mutator": "SwapBooleanLiteral",
            "span": {"start": [5, 7], "end": [5, 11]}, "original": "true", "replacement": "false",
            "strong": {"status": "survived"},
        }
        self.disputes = {}

    def record(self, at, *rows):
        # There is one extra comment above the mutation in Muter's copy.
        return compare_round(at, self.report, rows, {"a.swift": [3]}, self.disputes)["joined"]

    def test_shared_source_allows_only_the_recorded_exclusions(self):
        pristine = {"a.swift": "\n\n\n\nlet a=true"}
        verify_sources(self.report, pristine, {"a.swift": [3]})
        self.report["files"]["a.swift"]["source"] += " "
        with self.assertRaisesRegex(ValueError, "source differs"):
            verify_sources(self.report, pristine, {"a.swift": [3]})

    def test_shared_selection_is_independent_of_verdict(self):
        self.muter["status"] = "Killed"
        extra = dict(self.row, id="b.swift:5:7-5:11:SwapBooleanLiteral:false", file="b.swift")
        selected, disabled, counts = shared_changes(self.report, [self.row, extra], {"a.swift": [3]})
        self.assertEqual(selected, {self.row["id"]: "a.swift"})
        self.assertEqual(counts["supercov"], 2)
        self.assertEqual(counts["muter"], 1)
        self.assertFalse(disabled)
        joined = self.record(0, self.row)
        self.assertEqual(joined["same"], 0)
        verify_shared(selected, [self.row], joined)
        with self.assertRaisesRegex(ValueError, "selection changed"):
            verify_shared(selected, [extra], joined)
        with self.assertRaisesRegex(ValueError, "different sets"):
            verify_shared(selected, [self.row], dict(joined, muter=2))
        with self.assertRaisesRegex(ValueError, "missing verdict"):
            verify_shared(selected, [self.row], {**joined, "no verdict of one": 1})
        self.muter["replacement"] = "nil"
        with self.assertRaisesRegex(ValueError, "different edits"):
            shared_changes(self.report, [self.row], {"a.swift": [3]})

    def test_shared_selection_excludes_an_inseparable_pair(self):
        # A Muter comment disables an operator everywhere on the next line.
        extra = dict(self.muter, location={"start": {"line": 6, "column": 12},
                                         "end": {"line": 6, "column": 16}})
        file = self.report["files"]["a.swift"]
        file["source"] += ",true"
        file["mutants"].append(extra)
        added = {"a.swift": [3]}
        with self.assertRaisesRegex(ValueError, "no shared"):
            shared_changes(self.report, [self.row], added)
        self.report["files"]["b.swift"] = {"source": file["source"], "mutants": [self.muter]}
        added["b.swift"] = [3]
        other = dict(self.row, id="b.swift:5:7-5:11:SwapBooleanLiteral:false", file="b.swift")
        selected, disabled, counts = shared_changes(self.report, [self.row, other], added)
        self.assertEqual(selected, {other["id"]: "b.swift"})
        self.assertEqual(disabled, {("a.swift", 5, "SwapBooleanLiteral")})
        self.assertEqual(counts["common"], 2)
        self.assertEqual(counts["excluded with another edit on the same line"], 1)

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

    def test_records_changes_outside_the_join_and_within_a_verdict_category(self):
        extra = dict(self.row, id="b.swift:5:7-5:11:SwapBooleanLiteral:false", file="b.swift")
        first = snapshot(self.report, [self.row, extra], {"a.swift": [3]})
        extra["strong"] = {"status": "killed"}
        self.muter["status"] = "NoCoverage"
        again = snapshot(self.report, [self.row, extra], {"a.swift": [3]})
        changes = repeated([first, again, first])
        self.assertEqual(changes["supercov"], [
            {"edit": extra["id"], "verdicts": ["survived", "killed", "survived"]},
        ])
        self.assertEqual(changes["muter"][0]["verdicts"], ["Survived", "NoCoverage", "Survived"])
        self.assertEqual(changes["muter"][0]["edit"][:3], ("a.swift", 5, 7))

    def test_rejects_missing_verdict_or_different_work_at_the_same_size(self):
        with self.assertRaisesRegex(ValueError, "missing Supercov verdict"):
            snapshot(self.report, [dict(self.row, strong=None)], {})
        first = snapshot(self.report, [self.row], {})
        self.muter["replacement"] = "true"
        with self.assertRaisesRegex(ValueError, "muter edits changed"):
            repeated([first, snapshot(self.report, [self.row], {})])
        self.muter["replacement"] = "false"
        with self.assertRaisesRegex(ValueError, "supercov edits changed"):
            repeated([first, snapshot(self.report, [dict(self.row, id="other")], {})])

    def test_ambiguous_pairs_are_rejected(self):
        with self.assertRaisesRegex(ValueError, "duplicate Supercov"):
            self.record(0, self.row, self.row)
        self.report["files"]["a.swift"]["mutants"].append(self.muter)
        with self.assertRaisesRegex(ValueError, "duplicate Muter"):
            self.record(0, self.row)

    def test_equal_status_for_different_code_is_not_an_agreement(self):
        self.muter["replacement"] = "true"
        with self.assertRaisesRegex(ValueError, "different edits"):
            self.record(0, self.row)
        with self.assertRaisesRegex(ValueError, "mutation ID"):
            self.record(0, dict(self.row, id="unknown"))

    def test_ternary_compares_the_result_and_keeps_literal_spaces(self):
        line = 'a ? "x" : "y  z"'
        other = 'a ? "y  z" : "x"'
        self.report["files"]["a.swift"]["source"] = "\n\n// muter:disable next-line X\n\n\n" + line
        self.muter.update(mutatorName="SwapTernary", replacement=other, status="Killed",
                          location={"start": {"line": 6, "column": 1}, "end": {"line": 6, "column": len(line) + 1}})
        row = dict(self.row, mutator="SwapTernary", replacement='"y z" : "x"',
                   id=f'a.swift:5:5-5:{len(line)+1}:SwapTernary:{other[4:]}',
                   span={"start": [5, 5], "end": [5, len(line)+1]})
        self.assertEqual(self.record(0, row)["same"], 0)
        dispute, = self.disputes.values()
        self.assertEqual(dispute["row"]["replacement"], other[4:])
        self.assertEqual(dispute["row"]["original"], line[4:])

    def test_unicode_columns_count_code_units(self):
        text = '"🌱" == a'
        source = Source(text.encode())
        start, end = source.span({"start": [1, 6], "end": [1, 8]})
        self.assertEqual(source.data[start:end], b"==")
        self.assertEqual(source.column(1, 6), 8)
        with self.assertRaises(ValueError):
            source.column(1, 90)

    def test_compare_plain_xctest_and_swift_testing_totals_separately(self):
        plain = dict(label="hand-plain", code=0, xctest=2, testing=3)
        timed = dict(plain, label="supercov-mutants-1")
        verify_tests([dict(timed, code=1, testing=1), timed, plain])
        with self.assertRaisesRegex(ValueError, "expected"):
            verify_tests([dict(timed, testing=2, xctest=3), plain])
        with self.assertRaisesRegex(ValueError, "no test totals"):
            verify_tests([timed, dict(label="hand-plain", code=0)])

        with self.assertRaisesRegex(ValueError, "hand-1-test-0"):
            verify_tests([timed, plain, dict(plain, label="hand-1-test-0", xctest=1)])
        verify_tests([timed, plain, dict(plain, label="hand-1-test-0", xctest=1, code=1)])

    def test_counts_only_the_top_level_suite_of_each_bundle(self):
        text = """Test Suite 'ExampleTests' passed at 12:00
    Executed 2 tests, with 0 failures
Test Suite 'All tests' passed at 12:00
    Executed 3 tests, with 0 failures
Test Suite 'All tests' passed at 12:01
    Executed 1 test, with 0 failures
✔ Test run with 2 tests in 1 suite passed.
✔ Test run with 1 test passed."""
        self.assertEqual(count_tests(text), {"xctest": 4, "testing": 3, "bundles": [[1, 3], [1, 2]]})
        selected = text.replace("All tests", "Selected tests")
        self.assertEqual(count_tests(selected), count_tests(text))

    def test_coverage_compares_bundle_sizes_even_when_the_total_matches(self):
        plain = dict(label="plain-first-0", code=0, **count_tests("Test run with 2 tests\nTest run with 3 tests"))
        native = dict(label="llvm-cov-again-0-0", code=0, **count_tests("Test run with 3 tests\nTest run with 2 tests"))
        changed = dict(label="supercov-edit-1", code=0, **count_tests("Test run with 5 tests"))
        verify_coverage([native, plain, dict(label="lines", code=0)])
        with self.assertRaisesRegex(ValueError, "supercov-edit-1"):
            verify_coverage([plain, native, changed])
        with self.assertRaisesRegex(ValueError, "llvm-cov-again-0-0"):
            verify_coverage([plain, dict(native, **count_tests("Test run with 3 tests"))])
        with self.assertRaisesRegex(ValueError, "no successful plain"):
            verify_coverage([native, dict(plain, code=1)])
        with self.assertRaisesRegex(ValueError, "llvm-cov-again-0-0 failed"):
            verify_coverage([plain, dict(native, code=1)])
