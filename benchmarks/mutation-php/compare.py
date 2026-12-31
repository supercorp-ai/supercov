"""Audit every round after timing. Run from the project with Composer set up."""

from collections import Counter, defaultdict
from functools import cache
from hashlib import sha256
import json
import math
from pathlib import Path
import re
from statistics import median
import sys


def rows(path):
    with path.open() as stream:
        return [json.loads(line) for line in stream]


def timings(records, tool, rounds, *, compare_speed=True):
    steps = {"supercov": ("coverage", "mutants")}
    if tool == "infection":
        steps["infection"] = steps["supercov"]
    else:
        steps["pest"] = steps["pest-parallel"] = ("mutants",)
    wanted = {(name, i, step) for name, names in steps.items() for i in range(rounds) for step in names}
    times = {}
    for row in records:
        key = row["tool"], row["round"], row["step"]
        seconds = row["seconds"]
        # Infection can also exit 1 below a score. Check the full report below.
        exits = (0, 1) if key[::2] == ("infection", "mutants") else (0,)
        if key not in wanted or key in times or row["exit"] not in exits or not 0 < seconds < math.inf:
            raise ValueError(f"invalid or duplicate timing: {row}")
        times[key] = seconds
    if rounds < 1 or times.keys() != wanted:
        raise ValueError(f"missing timed steps: {wanted - times.keys()}")
    results = {}
    medians = {}
    for name, names in steps.items():
        by_step = {step: [times[name, i, step] for i in range(rounds)] for step in names}
        totals = [sum(pair) for pair in zip(*by_step.values())]
        medians[name] = median(totals)
        results[name] = {"median": round(medians[name], 1), "rounds": [round(t, 1) for t in totals],
                         **{step: round(median(ts), 1) for step, ts in by_step.items()}}
    for name, result in results.items():
        if compare_speed and name != "supercov":
            result["timesSupercov"] = round(medians[name] / medians["supercov"], 1)
    return results


def indexed(records):
    result = {}
    for row in records:
        if row["id"] in result:
            raise ValueError(f'duplicate id: {row["id"]}')
        result[row["id"]] = row
    if not result:
        raise ValueError("empty mutant list")
    return result


@cache
def source(file):
    return Path(file).read_bytes()


def program(file, mutator, data):
    # The original bytes for each path must match on both sides. Store a
    # digest of the entire changed file, including comments and whitespace.
    return file, mutator, sha256(data).hexdigest()


def supercov(export, edits, summary):
    result = {}
    for key, row in indexed(export).items():
        edit = edits[key]
        file = row["file"]
        original = source(file)
        start, end = edit["start"], edit["end"]
        # The id uses the operator's descriptor. The report's replacement
        # can include surrounding source, as in "protected function name".
        line, column = row["span"]["start"]
        last, stop = row["span"]["end"]
        expected_id = f"{file}:{line}:{column}-{last}:{stop}:{row['mutator']}:{edit['shown']}"
        if (file != edit["file"] or row["mutator"] != edit["mutator"]
                or line != edit["line"] or key != expected_id
                or not 0 <= start <= end <= len(original)):
            raise ValueError(f"inconsistent edit: {key}")
        made = original[:start] + edit["text"].encode() + original[end:]
        status = row["strong"]["status"]
        if status not in {"killed", "timeout", "survived", "no-coverage"}:
            raise ValueError(f"missing verdict: {key} {status}")
        result[key] = program(file, row["mutator"], made), status
    totals = Counter(status for _, status in result.values())
    expected = {"mutants": len(result), "ran": len(result) - totals["no-coverage"],
                "noCoverage": totals["no-coverage"], "commandExitCode": 0,
                **{s: totals[s] for s in ("killed", "timeout", "survived")}}
    if any(summary[k] != v for k, v in expected.items()):
        raise ValueError("Supercov summary differs from its export")
    return result


def infection(project, report):
    stats = report["stats"]
    fields = {"escaped": "escapedCount", "timeouted": "timeOutCount", "killed": "killedCount",
              "killedByStaticAnalysis": "killedByStaticAnalysisCount", "errored": "errorCount",
              "syntaxErrors": "syntaxErrorCount", "uncovered": "notCoveredCount", "ignored": "ignoredCount"}
    if report.keys() - {"stats"} != fields.keys() or any(len(report[k]) != stats[v] for k, v in fields.items()):
        raise ValueError("Infection counts differ from the listed verdicts")
    result = {}
    for status in fields:
        for item in report[status]:
            at = item["mutator"]
            file = at["originalFilePath"].split(f"/{project}/", 1)[1]
            if item["id"] in result or at["originalSourceCode"].encode() != source(file):
                raise ValueError(f'duplicate id or different source: {item["id"]}')
            result[item["id"]] = program(file, at["mutatorName"], at["mutatedSourceCode"].encode()), status
    if not result or len(result) + stats["skippedCount"] != stats["totalMutantsCount"]:
        raise ValueError("incomplete Infection report")
    return result


def join(ours, theirs):
    def group(records):
        grouped = defaultdict(list)
        for key, (edit, status) in records.items():
            grouped[edit].append((key, status))
        return grouped

    left, right = group(ours), group(theirs)
    shared = left.keys() & right.keys()
    pairs = [edit for edit in sorted(shared) if len(left[edit]) == len(right[edit]) == 1]
    differ, unjudged = [], Counter()
    for edit in pairs:
        (key, a), (other, b) = left[edit][0], right[edit][0]
        if a not in ("killed", "survived") or b not in ("killed", "escaped"):
            unjudged[f"{a} / {b}"] += 1
        elif (a == "killed") != (b == "killed"):
            differ.append({"id": key, "infectionId": other, "supercov": a, "infection": b})
    joined = len(pairs) - sum(unjudged.values())
    return {"unique": len(pairs), "joined": joined, "agree": joined - len(differ),
            "disagreements": differ, "unjudged": unjudged,
            "ambiguous": len(shared) - len(pairs),
            "withoutUniqueMatch": {"supercov": len(ours) - len(pairs), "infection": len(theirs) - len(pairs)}}


def changed(samples):
    first = samples[0]
    for sample in samples[1:]:
        if sample.keys() != first.keys() or any(sample[k][0] != first[k][0] for k in first):
            raise ValueError("edits changed between rounds")
    return {k: [trial[k][1] for trial in samples] for k, (_, status) in first.items()
            if any(trial[k][1] != status for trial in samples[1:])}


def log(path):
    return re.sub(r"\x1b\[[0-9;]*m", "", path.read_text(errors="replace"))


def tests(text):
    if match := re.search(r"(?:OK \(|Tests: )(\d+)(?: tests?|,)", text):
        return int(match[1])
    if match := re.search(r"Tests:\s+(.+?)\s+\(\d+ assertions?\)", text):
        return sum(map(int, re.findall(r"\d+", match[1])))
    raise ValueError("missing test count")


def pest(text, count):
    if tests(text) != count:
        raise ValueError("Pest test count changed")
    line, = re.findall(r"^ *Mutations:[ \t]*(.+)$", text, re.MULTILINE)
    totals = {}
    for term in line.strip().split(", "):
        match = re.fullmatch(r"(\d+) (untested|timeout|tested)", term)
        if not match or match[2] in totals:
            raise ValueError("invalid or duplicate Pest count")
        totals[match[2]] = int(match[1])
    if not sum(totals.values()):
        raise ValueError("empty Pest results")
    return line.strip(), sum(totals.values())


def compare(project, tool, out, rounds):
    # See docs/mutation.md. PHPUnit uses sebastian/diff itself and can
    # already have the original class loaded before Infection replaces it.
    limit = "PHPUnit can run the original sebastian/diff code under Infection." if project == "diff" else None
    seconds = timings(rows(out / "times.jsonl"), tool, rounds, compare_speed=limit is None)
    edits = indexed(rows(out / "edits.jsonl"))
    count = tests(log(out / "plain.log"))
    samples = defaultdict(list)
    reports = []
    pest_total = None
    for i in range(rounds):
        coverage = log(out / f"supercov-coverage-{i}.log")
        if not count or tests(coverage) != count or f"PHP coverage: {count} test(s)" not in coverage:
            raise ValueError(f"Supercov test count changed in round {i}")
        summary, = [json.loads(line) for line in log(out / f"supercov-{i}.log").splitlines() if line.startswith("{")]
        if f'/runs/{summary["run"]}/' not in coverage:
            raise ValueError(f"wrong Supercov run in round {i}")
        ours = supercov(rows(out / f"supercov-{i}.jsonl"), edits, summary["summary"])
        samples["supercov"].append(ours)
        counts = {"supercov": Counter(status for _, status in ours.values())}
        result = {"round": i, "counts": counts}
        if tool == "infection":
            if tests(log(out / f"infection-coverage-{i}.log")) != count:
                raise ValueError(f"Infection test count changed in round {i}")
            with (out / f"infection-{i}.json").open() as stream:
                theirs = infection(project, json.load(stream))
            counts["infection"] = Counter(status for _, status in theirs.values())
            samples["infection"].append(theirs)
            result["join"] = join(ours, theirs)
        else:
            # Pest exposes aggregate results only.
            for name in ("pest", "pest-parallel"):
                text = log(out / f"{name}-{i}.log")
                counts[name], total = pest(text, count)
                if pest_total is not None and total != pest_total:
                    raise ValueError("Pest mutant count changed between runs")
                pest_total = total
        reports.append(result)
    return {"project": project, **({"comparisonLimit": limit} if limit else {}),
            "seconds": seconds, "tests": count, "rounds": reports,
            "changed": {name: changed(trials) for name, trials in samples.items()}}


if __name__ == "__main__":
    _, name, other, directory, n = sys.argv
    print(json.dumps(compare(name, other, Path(directory), int(n)), indent=2))
