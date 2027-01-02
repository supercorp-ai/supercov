import unittest

from verdicts import (Source, checked_selection, compare_round, measured_run, repeated, shared_changes,
                      snapshot, test_outcomes as outcomes, test_totals as count_tests, verify_coverage,
                      verify_record, verify_shared, verify_sources, verify_tests)


class SwiftStrongReport(unittest.TestCase):
    log = """Test run with 2 tests passed.
[coverage] evidence: /src/.supercov/runs/run_ab12/evidence.raw.gz
[supercov] Swift coverage: 2 test(s) across 2 source file(s)
Strong mutation for run_ab12 (1 of its 2 mutants, in a.swift): mutation score 100.0%
  killed        1
  timeout       0
  survived      0
  no coverage   0
  equivalent    0
  error         0
  ran 1 mutant(s) in 10 ms"""

    def setUp(self):
        self.hit = dict(id="one", file="a.swift", strong=dict(status="killed", killedBy="test"))
        self.other = dict(id="two", file="b.swift", strong=None)
        self.record = dict(run="run_ab12", mutantSet="muter@17", mutants={"one": self.hit["strong"]})

    def test_summary_belongs_to_the_measured_run(self):
        self.assertEqual(measured_run(self.log), "run_ab12")
        for bad in (self.log.replace("run_ab12", "run_b", 1), self.log.replace("2 tests", "1 test"), self.log * 2):
            with self.assertRaises(ValueError):
                measured_run(bad)

    def test_progress_can_quote_the_last_swift_testing_summary(self):
        summary = "✔ Test run with 2 tests in 1 suite passed after 0.001 seconds."
        progress = (
            f"[supercov]   starting: the command's last line: \"{summary}\"\n"
            f"[supercov]   nothing has ended for 2m10s and no test is running: the command's last line: \"{summary}\"\n"
        )
        log = self.log.replace("Test run with 2 tests passed.", summary + "\n" + progress)
        self.assertEqual(measured_run(log), "run_ab12")
        self.assertEqual(count_tests(log)["bundles"], [[], [2]])
        for bad in (log.replace(summary, "", 1), log.replace(summary, "Test run with 1 test passed.", 1),
                    log + "\n" + summary):
            with self.assertRaises(ValueError):
                measured_run(bad)

    def test_file_and_shared_runs_include_every_requested_verdict_once(self):
        both = [self.hit, self.other]
        self.assertEqual(checked_selection(self.log, both, {"a.swift"}, None), [self.hit])
        self.assertEqual(checked_selection(self.log, both, set(), {"one": "a.swift"}), [self.hit])
        for rows in ([self.hit], both * 2, [self.hit, dict(self.other, strong=self.hit["strong"])],
                     [dict(self.hit, strong=None), self.other]):
            with self.assertRaises(ValueError):
                checked_selection(self.log, rows, {"a.swift"}, None)
        with self.assertRaisesRegex(ValueError, "requested"):
            checked_selection(self.log, both, set(), {"two": "b.swift"})

    def test_summary_counts_even_mutants_without_a_counterpart(self):
        for bad in (self.log.replace("killed", "unknown"), self.log.replace("killed        1", "killed        0"),
                    self.log + "\n  error    0"):
            with self.assertRaisesRegex(ValueError, "totals"):
                checked_selection(bad, [self.hit, self.other], {"a.swift"}, None)

    def test_only_a_passing_test_can_be_named_for_a_kill(self):
        verify_record("run_ab12", [self.hit], self.record, {"test": "passed"})
        for tests in ({}, {"test": "skipped"}, {"test": "failed"}):
            with self.assertRaisesRegex(ValueError, "killing test"):
                verify_record("run_ab12", [self.hit], self.record, tests)
        unnamed = dict(status="killed")
        verify_record("run_ab12", [dict(self.hit, strong=unnamed)], dict(self.record, mutants={"one": unnamed}), {})

    def test_setup_cannot_kill_a_mutant(self):
        setup = ".::#<outside every test>"
        strong = dict(status="killed", killedBy=setup)
        with self.assertRaisesRegex(ValueError, "killing test"):
            verify_record("run_ab12", [dict(self.hit, strong=strong)],
                          dict(self.record, mutants={"one": strong}), {setup: "passed"})

    def test_record_must_match_the_run_and_export(self):
        for change in (dict(run="run_b"), dict(mutantSet="other"), dict(mutants={}),
                       dict(anchors={"one": "different"}), dict(mutants={"one": {"status": "timeout"}})):
            with self.assertRaises(ValueError):
                verify_record("run_ab12", [self.hit], dict(self.record, **change), {"test": "passed"})

    def test_test_list_can_be_split_by_size(self):
        def page(offset):
            row = dict(id=str(offset), outcome="passed")
            return dict(data=dict(run="run_ab12", tests=[row]),
                        pagination=dict(offset=offset, returned=1, total=2, nextOffset=1, hasMore=not offset))

        self.assertEqual(outcomes("run_ab12", page, 2), {"0": "passed", "1": "passed"})
        with self.assertRaisesRegex(ValueError, "incomplete"):
            outcomes("run_ab12", page, 3)
        with self.assertRaisesRegex(ValueError, "page"):
            outcomes("run_ab12", lambda _: page(0), 2)
        with self.assertRaisesRegex(ValueError, "run"):
            outcomes("run_b", page, 2)
        detail = page(0)
        detail["data"]["paginationAppliesTo"] = "lines, hits/hitDetails, decisions, and phases independently within the test"
        self.assertEqual(outcomes("run_ab12", lambda _: detail, 1), {"0": "passed"})

    def test_only_real_tests_count_toward_the_swift_total(self):
        setup = dict(id=".::#<outside every test>", outcome="passed")
        hit = dict(id="case", outcome="passed")
        skip = dict(id="other", outcome="skipped")

        def page(*rows):
            return lambda _: dict(data=dict(run="run_ab12", tests=rows),
                                  pagination=dict(offset=0, returned=len(rows), total=len(rows), hasMore=False))

        baseline = outcomes("run_ab12", page(setup, hit, skip), 2)
        self.assertEqual(baseline, {"case": "passed", "other": "skipped"})
        self.assertEqual(outcomes("run_ab12", page(skip, hit), 2, baseline), baseline)
        for rows in [(hit, setup), (hit, skip, dict(hit, id="third")), (hit, dict(skip, id="")),
                     (hit, dict(skip, outcome="failed")), (hit, dict(skip, outcome="unknown"))]:
            with self.assertRaises(ValueError):
                outcomes("run_ab12", page(*rows), 2)
        for rows in [(hit, dict(skip, id="third")), (hit, dict(skip, outcome="passed"))]:
            with self.assertRaisesRegex(ValueError, "warm"):
                outcomes("run_ab12", page(*rows), 2, baseline)

    def test_single_test_detail_checks_the_outcome_and_identity_too(self):
        for row in [dict(id=".::#<outside every test>", outcome="passed"), dict(id="a", outcome="failed"),
                    dict(id="b", outcome="passed")]:
            detail = dict(data=dict(run="run_ab12", paginationAppliesTo="observations", tests=[row]))
            with self.assertRaises(ValueError):
                outcomes("run_ab12", lambda _: detail, 1, {"a": "passed"})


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
