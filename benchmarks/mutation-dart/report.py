"""Rebuild one runner's Markdown summary and detailed comparison from its artifacts."""

from collections import Counter
import json
import math
import re
from pathlib import Path
import sys

OPERATORS = {
    "logical": "LogicalOperator", "equality": "EqualityOperator", "relational": "EqualityOperator",
    "arithmetic": "ArithmeticOperator", "incdec": "UpdateOperator", "number-literal": "NumberLiteral",
    "bool-literal": "BooleanLiteral", "remove-not": "BooleanLiteral", "unary-minus": "UnaryOperator",
    "null-coalesce": "NullCoalescing", "return-value": "ReturnValue", "negate-condition": "NegatedCondition",
    "void-call": "CallExpression", "remove-assignment": "RemovedAssignment",
}


def replacement(row):
    op = row["operator"]
    if op in ("remove-not", "unary-minus", "void-call", "remove-assignment"):
        return "removed"
    if op == "null-coalesce":
        return "right side"
    if op == "negate-condition":
        return "negated"
    if op == "return-value":
        target = row["description"].rpartition(" → return ")[2]
        return "negated" if target.startswith("!(") else target
    return row["description"].rpartition(" → ")[2]


def matches(reference, candidate):
    if (reference["file"] != candidate["file"]
            or OPERATORS.get(reference["operator"]) != candidate["mutator"]
            or reference["original"] != candidate["original"]):
        return False
    expected = replacement(reference)
    actual = candidate["id"].rsplit(":", 1)[-1]
    if expected != actual:
        # mutant prints small hexadecimal integer replacements in decimal.
        if (reference["operator"] != "number-literal"
                or not re.fullmatch(r"0[xX][a-fA-F0-9]{1,8}", actual)
                or str(int(actual, 16)) != expected):
            return False
    # mutant points at a binary operator. Supercov names the expression
    # containing it. Demand the same original text and a position inside it.
    start, end = candidate["span"]["start"], candidate["span"]["end"]
    point = [reference["line"], reference["column"]]
    if reference["operator"] in ("logical", "arithmetic", "equality", "relational", "null-coalesce"):
        if not start <= point < end:
            return False
    elif point != start:
        return False
    return True


def decision(status):
    if status in ("killed", "killedByGolden", "timeout"):
        return True
    if status in ("survived", "noCoverage", "noTests", "no-coverage"):
        return False
    return None


def compare(reference, candidate):
    """Only join a change with one match in both directions."""
    links = [[i for i, row in enumerate(candidate) if matches(ref, row)] for ref in reference]
    uses = Counter(i for indexes in links for i in indexes)
    pairs, unpaired, used = [], [], set()
    for ref, indexes in zip(reference, links):
        if len(indexes) != 1 or uses[indexes[0]] != 1:
            unpaired.append(ref)
            continue
        i = indexes[0]
        used.add(i)
        row = candidate[i]
        a, b = ref["status"], row["strong"]["status"]
        verdict = "undecided" if None in (decision(a), decision(b)) else "agree" if decision(a) == decision(b) else "different"
        pairs.append({"id": row["id"], "mutant": a, "supercov": b, "verdict": verdict})
    return {"pairs": pairs, "mutantOnly": unpaired, "supercovOnly": [row for i, row in enumerate(candidate) if i not in used]}


def rows(path):
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


def check_baseline(rival):
    # mutant can finish successfully after dropping a file that failed
    # before any changes were applied. Its mutation totals still add up.
    baseline = rival.get("baseline")
    if not isinstance(baseline, dict):
        raise ValueError("missing mutant baseline")
    files = baseline.get("testFiles")
    if (not isinstance(files, list) or not files or not all(isinstance(f, str) and f for f in files)
            or baseline.get("failures") != [] or baseline.get("excludedTestFiles") != {}):
        raise ValueError("missing, failing or incomplete mutant baseline, see failures and excludedTestFiles")


def measured_tests(log):
    counts = re.findall(r"^\[supercov\] Dart coverage: (\d+) test\(s\) across \d+ source file\(s\)$",
                        log, re.MULTILINE)
    if len(counts) != 1 or not int(counts[0]):
        raise ValueError("missing, empty or ambiguous Supercov test count")
    return int(counts[0])


def measured_command(log):
    commands = re.findall(r"^\[supercov\] measuring first \([^)]+\): (.+)$", log, re.MULTILINE)
    if len(commands) != 1 or commands[0] not in ("flutter test --no-pub", "dart test"):
        raise ValueError("missing, ambiguous or partial Supercov test command")
    return commands[0]


def check_commands(times, clean, edit, full_files, edit_files):
    if clean != edit:
        raise ValueError("test command changed after the edit")
    if len(set(full_files)) != len(full_files) or len(set(edit_files)) != len(edit_files):
        raise ValueError("duplicate baseline test files")
    if not set(edit_files) <= set(full_files):
        raise ValueError("unexpected test files after the edit")
    if any("runner" in row or "testFiles" in row for row in times):
        if clean != "flutter test --no-pub" or any(row.get("runner") != "flutter" for row in times):
            raise ValueError("expected both tools to use flutter test")
        for row in times:
            files = row.get("testFiles")
            if not isinstance(files, list) or Counter(files) != Counter(full_files):
                raise ValueError("baseline test files do not match the package")
    # Earlier artifacts had no package inventory. They still record the
    # actual Supercov command. The pinned mutant runs flutter test itself.
    if clean == "dart test":
        return "Supercov ran `dart test` and mutant ran `flutter test`. These timings include different test runners."
    return "Both tools used `flutter test --no-pub`."


def changes(rows, key, file):
    # The only edit is a comment appended to one file. Compare each
    # tool with itself: the two tools can generate different mutations.
    selected = [r for r in rows if r["file"] == file]
    ids = {r.get(key) for r in selected}
    if not ids or not all(ids) or len(ids) != len(selected):
        raise ValueError(f"missing or duplicate mutation identifiers for {file}")
    return ids


def read_roster(path, timing, run, count, candidate):
    # Older reports predate the roster. A new measurement must have both
    # the marker and the export, including on the edited pass.
    if "testRoster" not in timing and not path.exists():
        return None
    if timing.get("testRoster") != 1 or not path.is_file():
        raise ValueError("missing Supercov test roster")
    saved = json.loads(path.read_text())
    if not isinstance(saved, dict) or not run or saved.get("run") != run:
        raise ValueError("test roster belongs to another run")
    tests = saved.get("tests")
    if not isinstance(tests, list) or len(tests) != count:
        raise ValueError("test roster does not match the measured count")
    outcomes = {}
    files = set()
    for entry in tests:
        if not isinstance(entry, list) or len(entry) != 3 or not all(isinstance(s, str) for s in entry):
            raise ValueError("malformed test roster entry")
        file, name, status = entry
        test = f"{file}::{name}"
        if test in outcomes or status not in ("passed", "skipped"):
            raise ValueError(f"duplicate or unsuccessful baseline test {test}")
        outcomes[test] = status
        files.add(file)
    if files != set(timing["testFiles"]):
        raise ValueError("test roster does not cover the package test files")
    for row in candidate:
        strong = row["strong"]
        test = strong.get("killedBy")
        if test is not None and (strong["status"] != "killed" or outcomes.get(test) != "passed"):
            raise ValueError(f"invalid detection by {test} for {row['id']}")
    return outcomes


def check_edit(clean, edit, file):
    for tool, key in [("mutant", "key"), ("supercov", "id")]:
        if changes(clean[tool], key, file) != changes(edit[tool], key, file):
            raise ValueError(f"{tool} did not repeat the same changes to {file}")
    if clean["tests"] != edit["tests"]:
        raise ValueError("Supercov test count changed after a comment-only edit")
    if clean.get("roster") != edit.get("roster"):
        raise ValueError("test names or outcomes changed after a comment-only edit")


def check_totals(tool, summary, statuses):
    # A cached decision can appear in the export even when the edited
    # pass did not rerun it. Compare verdicts, not the number rerun.
    labels = {"killed", "timeout", "survived", "noCoverage"}
    if tool == "mutant":
        labels.update(("killedByGolden", "noTests", "invalid", "skipped", "pending"))
    else:
        labels.update(("equivalent", "error", "unviable", "unplaceable"))
    counts = Counter("noCoverage" if s == "no-coverage" else s for s in statuses)
    if counts.keys() - labels or any(summary.get(name, 0) != counts[name] for name in labels):
        raise ValueError(f"{tool} summary disagrees with the exported verdicts")


def read_stage(out, stage, times):
    by_tool = {row["tool"]: row for row in times if row["stage"] == stage}
    a, b = by_tool["mutant"], by_tool["supercov"]
    if a["file"] != b["file"] or bool(a["file"]) != (stage == "edit"):
        raise ValueError("different source scopes")
    report, = (out / f"{stage}-mutant").glob("*.json")
    rival = json.loads(report.read_text())
    check_baseline(rival)
    reference = rival["mutants"]
    result = json.loads((out / f"{stage}-supercov.stdout").read_text())
    summary = result["summary"]
    # A --file pass exports the whole plan, including untouched files.
    candidate = [m for m in rows(out / f"{stage}-supercov.jsonl") if not b["file"] or m["file"] == b["file"]]
    if (not reference or rival["summary"]["total"] != len(reference)
            or not all(m.get("key") for m in reference) or len({m["key"] for m in reference}) != len(reference)
            or any(m["status"] in ("pending", "skipped") or (a["file"] and m["file"] != a["file"])
                   for m in reference)):
        raise ValueError("incomplete or out-of-scope mutant report")
    # The outer command's status is in times.jsonl. commandExitCode inside
    # a strong pass belongs to the test process and can reflect a kill.
    if (not candidate or summary["error"] or any(summary["notRun"].values())
            or summary["mutants"] != len(candidate) or any(not m["strong"] for m in candidate)
            or not all(m.get("id") for m in candidate) or len({m["id"] for m in candidate}) != len(candidate)):
        raise ValueError("incomplete Supercov strong pass")
    check_totals("mutant", rival["summary"], (m["status"] for m in reference))
    check_totals("Supercov", summary, (m["strong"]["status"] for m in candidate))
    log = (out / f"{stage}-supercov.log").read_text()
    tests = measured_tests(log)
    roster = read_roster(out / f"{stage}-supercov-tests.json", b, result.get("run"), tests, candidate)
    compared = compare(reference, candidate)
    counts = Counter(pair["verdict"] for pair in compared["pairs"])
    if not counts["agree"] + counts["different"]:
        raise ValueError("no common decisions")
    # Keep both raw spellings in the saved pairs.
    names = {"noCoverage": "no-coverage"}
    other_status = sum(p["verdict"] == "agree" and names.get(p["mutant"], p["mutant"]) != p["supercov"]
                       for p in compared["pairs"])
    (out / f"{stage}-comparison.json").write_text(json.dumps(compared, indent=2) + "\n")
    line = (f"| {stage} | {a['seconds']:.2f} s | {b['seconds']:.2f} s | {a['seconds']/b['seconds']:.2f}× "
            f"| {len(reference)} | {len(candidate)} | {counts['agree'] - other_status} | {other_status} | {counts['different']} | {counts['undecided']} "
            f"| {len(compared['mutantOnly'])} / {len(compared['supercovOnly'])} |")
    return line, dict(mutant=reference, supercov=candidate, tests=tests, log=log,
                      files=rival["baseline"]["testFiles"], roster=roster)


def report(out):
    times = rows(out / "times.jsonl")
    expected = {(stage, tool) for stage in ("clean", "edit") for tool in ("mutant", "supercov")}
    if (len(times) != 4 or len({(r["project"], r["commit"]) for r in times}) != 1
            or any(r["exitCode"] != 0 or not math.isfinite(r["seconds"]) or r["seconds"] <= 0 for r in times)
            or {(r["stage"], r["tool"]) for r in times} != expected):
        raise ValueError("missing, failed or mismatched runs")
    first, clean = read_stage(out, "clean", times)
    second, edit = read_stage(out, "edit", times)
    check_edit(clean, edit, next(row["file"] for row in times if row["stage"] == "edit"))
    note = check_commands(times, measured_command(clean["log"]), measured_command(edit["log"]), clean["files"], edit["files"])
    print(f"### {times[0]['project']} at {times[0]['commit']}\n")
    print(f"{note} The mutant baseline covered {len(clean['files'])} test files on the full run and {len(edit['files'])} on the edit.\n")
    if clean["roster"] is not None:
        print(f"Supercov recorded the same {clean['tests']} tests and outcomes before and after the edit. "
              "Every test named as detecting a mutation passed in the corresponding baseline.\n")
    else:
        print("These older results only checked the number of Supercov tests across the edit.\n")
    print("Elapsed time includes each tool’s own mutants and Supercov’s measured test run. Speed is mutant time divided by Supercov time. "
          "The edit reruns one source file. Kills and timeouts both count as detected. The table treats noCoverage and no-coverage as the same status. Other statuses with the same detection result are separate. Invalid and unviable pairs are undecided. "
          "The comparison JSON files include all unmatched changes and each paired verdict.\n")
    print("| Run | mutant | Supercov | Speed | mutant count | Supercov count | Same status | Same result, other status | Differ | Undecided | Unmatched (mutant / Supercov) |")
    print("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
    print(first, second, sep="\n")
    print(f"\nSupercov reported {clean['tests']} tests in both runs. "
          "Each tool repeated its own set of changes in the edited file.")


if __name__ == "__main__":
    report(Path(sys.argv[1]))
