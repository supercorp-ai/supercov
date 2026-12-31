"""Audit each timed run, retaining the exact edits on which the tools disagree."""
import json
import math
import os
import re
import subprocess
import sys
from collections import Counter
from pathlib import Path


DETECTED = {"killed", "timeout"}
STRONG = {"killed", "survived", "timeout", "no-coverage", "equivalent"}
WEAK_NEGATIVE = {"not-reached", "not-infected", "equivalent"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def unique(items):
    result = {}
    for key, value in items:
        require(key not in result, f"duplicate key {key}")
        result[key] = value
    return result


def read(path):
    return json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique)


def lines(path):
    with path.open(encoding="utf-8") as file:
        for line in file:
            yield json.loads(line, object_pairs_hook=unique)


def check_round(plan, mutmut, strong, exported, command, times):
    """Match both verdict files and the public export to mutmut's source plan."""
    expected = set(plan.values())
    require(len(expected) == len(plan) > 0, "missing or duplicate planned edits")
    require(mutmut.keys() == plan.keys(), "mutmut results differ from the plan")
    ours = strong["mutants"]
    require(ours.keys() == expected == exported.keys(), "Supercov results differ from the plan")
    require(strong["run"] == command["run"], "wrong Supercov run")
    require(strong["mutantSet"] == command["mutantSet"] == "mutmut@3.8.1", "unexpected mutant set")

    summary = command["summary"]
    m, s = times["mutmut"], times["supercov"]
    require(m["exit"] == s["measureExit"] == s["strongExit"] == summary["commandExitCode"] == 0,
            "a measured command failed")
    require(all(math.isfinite(t["seconds"]) and t["seconds"] > 0 for t in (m, s)), "invalid time")
    require(m["mutants"] == s["mutants"] == summary["mutants"] == len(plan), "wrong mutant count")
    require(m["tested"] == sum(x != "no tests" for x in mutmut.values()), "wrong tested count")
    require(s["ran"] == summary["ran"], "wrong ran count")

    pairs = Counter()
    observations = {}
    counts = Counter(v["status"] for v in ours.values())
    for status in sorted(STRONG):
        key = "noCoverage" if status == "no-coverage" else status
        require(summary[key] == counts[status], f"wrong {status} count")
    for name, key in sorted(plan.items()):
        left, right, row = mutmut[name], ours[key]["status"], exported[key]
        require(left in DETECTED | {"survived", "no tests"}, f"missing mutmut verdict for {name}")
        require(right in STRONG, f"missing strong verdict for {key}")
        weak = row["status"]
        require(weak in WEAK_NEGATIVE | {"infected", "unknown"}, f"missing weak verdict for {key}")
        require({k: v for k, v in row["strong"].items() if k != "anchor"} == ours[key],
                f"exported verdict differs for {key}")
        pairs[f"{left} / {right}"] += 1
        disagreement = (left in DETECTED) != (right in DETECTED)
        contradiction = weak in WEAK_NEGATIVE and (left in DETECTED or right in DETECTED)
        observations[key] = dict(id=key, name=name, mutmut=left, supercov=right, weak=weak,
                                 killedBy=ours[key].get("killedBy"), detectionDiffers=disagreement,
                                 weakConflict=contradiction)
    return dict(matched=len(plan), pairs=dict(sorted(pairs.items())), observations=observations)


def disputed(results):
    keys = set()
    for key in results[0]["observations"]:
        rows = [r["observations"][key] for r in results]
        if (any(r["detectionDiffers"] or r["weakConflict"] for r in rows)
                or len({r["supercov"] in DETECTED for r in rows}) > 1):
            keys.add(key)
    for result in results:
        observations = result.pop("observations")
        result["disputed"] = [observations[k] for k in sorted(keys)]
    return results


def verify(out, rounds):
    ids = list(lines(out / "ids.jsonl"))
    plan = unique((r["mutmut"], r["id"]) for r in ids)
    times = list(lines(out / "times.jsonl"))
    require(rounds > 0 and len(times) == 2 * rounds, "incomplete timing records")
    results = []
    for i in range(1, rounds + 1):
        timed = unique((t["tool"], t) for t in times if t["round"] == i)
        m, s = out / f"mutmut-{i}", out / f"supercov-{i}"
        require(timed["mutmut"] == dict(read(m / "mutmut-timing.json"), tool="mutmut", round=i),
                "mutmut timing differs")
        timing = read(s / "timing.json")
        seconds = round(timing["measureSeconds"] + timing["strongSeconds"], 2)
        require(timed["supercov"] == dict(timing, tool="supercov", round=i, seconds=seconds),
                "Supercov timing differs")
        result = check_round(plan, read(m / "mutmut-results.json"), read(s / "strong-mutation.json"),
                             unique((r["id"], r) for r in lines(s / "weak.jsonl")), read(s / "strong.json"), timed)
        results.append(dict(round=i, **result))
    return disputed(results)


def edited(text, edit):
    """mutmut-parity.py counts lines and Unicode code points from one."""
    starts = [0] + [i + 1 for i, char in enumerate(text) if char == "\n"]

    def offset(pair):
        line, column = pair
        require(1 <= line <= len(starts) and column >= 1, f"invalid position {pair}")
        pos = starts[line - 1] + column - 1
        require(pos < (starts + [len(text) + 1])[line], f"invalid column {pair}")
        return pos

    start, end = offset(edit["start"]), offset(edit["end"])
    require(start <= end, "reversed edit")
    changed = text[:start] + edit["text"] + text[end:]
    require(changed != text, "empty edit")
    return changed


def outcome(code, log):
    text = re.sub(r"\x1b\[[0-9;]*m", "", log).strip()
    last = text.splitlines()[-1] if text else ""
    if errors := re.search(r"\b([1-9]\d*) errors?\b", last):
        # A fixture error alone cannot prove a detection. A completed
        # suite can also report explicit failures of other, named tests.
        names = [line[7:].split(" - ", 1)[0] for line in text.splitlines() if line.startswith("FAILED ")]
        failed = re.search(r"\b([1-9]\d*) failed\b", last)
        if (code == 1 and failed and len(names) == int(failed[1])
                and len(re.findall(r"^ERROR ", text, re.M)) == int(errors[1])):
            count = sum(map(int, re.findall(r"(\d+) (?:passed|failed|skipped|errors?)\b", last)))
            return "failed with errors", (names, count)
        return "inconclusive", []
    if code == 0 and re.search(r"\b[1-9]\d* passed\b", last):
        return "passed", re.findall(r"\d+ (?:passed|failed|skipped|subtests passed)", last)
    if code == 1 and re.search(r"\b[1-9]\d* failed\b", last):
        return "failed", [line[7:].split(" - ", 1)[0] for line in text.splitlines() if line.startswith("FAILED ")]
    if code == 4 and "ImportError while loading conftest" in text:
        return "import failure", []
    return "inconclusive", []


def pytest(src, out, label):
    # A same-size edit made in the same second can reuse a stale .pyc.
    env = dict(os.environ, PYTHONDONTWRITEBYTECODE="1", PYTHONPYCACHEPREFIX=str(out / "pyc" / label))
    path = out / f"{label}.log"
    with path.open("wb") as stream:
        result = subprocess.run(["timeout", "120", "python", "-m", "pytest", "-q", "-p", "no:cacheprovider"],
                                cwd=src, env=env, stdout=stream, stderr=subprocess.STDOUT)
    return outcome(result.returncode, path.read_text(encoding="utf-8", errors="replace"))


def variable_test(rows, observations, failures):
    """Only plain pytest can show that the same physical change both passes and fails."""
    if set(observations) != {"failed", "passed"} or any(row["weak"] in WEAK_NEGATIVE for row in rows):
        return None
    tests = {row["killedBy"] for row in rows if row["supercov"] in DETECTED}
    if len(tests) != 1 or None in tests:
        return None
    test = tests.pop()
    if len(failures) == observations.count("failed") and all(names == [test] for names in failures):
        return test
    return None


def replay(src, entries, reports, run):
    """Check contested detections against plain pytest on the physical edit."""
    conflicts = {}
    for report in reports:
        for conflict in report["disputed"]:
            conflicts.setdefault(conflict["id"], []).append(conflict)
    if not conflicts:
        return []
    control = run("control")
    require(control[0] == "passed", "plain pytest failed")
    results = []
    for index, key in enumerate(sorted(conflicts)):
        row = entries[key]
        target = (src / row["file"]).resolve()
        require(target.is_relative_to(src) and target.suffix == ".py", "invalid source path")
        original = target.read_bytes()
        changed = edited(original.decode("utf-8"), row["edit"]).encode("utf-8")
        observations, failures = [], []
        # Fix the sample size before seeing a single direct outcome. Three
        # draws often miss one side of a randomized detection.
        detections = {item["supercov"] in DETECTED for item in conflicts[key]}
        for attempt in range(24 if len(detections) > 1 else 3):
            label = f"edit-{index}-{attempt}"
            try:
                target.write_bytes(changed)
                status, counts = run(label)
            finally:
                target.write_bytes(original)
            require(run(label + "-control") == control, f"failed control after {label}")
            if status == "failed with errors":
                names, count = counts
                if (control[1] != [f"{count} passed"]
                        or any(item["killedBy"] not in names for item in conflicts[key])):
                    status = "inconclusive"
            if status == "passed" and counts != control[1]:
                status = "inconclusive"
            if status == "failed":
                failures.append(counts)
            observations.append(status)
        consistent = len(set(observations)) == 1 and observations[0] != "inconclusive"
        detected = observations[0] in {"failed", "failed with errors", "import failure"}
        supported = consistent and all(
            (item["supercov"] in DETECTED) == detected and not (detected and item["weak"] in WEAK_NEGATIVE)
            for item in conflicts[key]
        )
        results.append(dict(id=key, logPrefix=f"edit-{index}", observations=observations,
                            supportsSupercov=supported,
                            variableTest=variable_test(conflicts[key], observations, failures)))
    return results


def main(out, rounds, src):
    results = verify(out, rounds)
    report = dict(rounds=results)
    path = out / "agreement.json"
    path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    for row in results:
        conflicts = sum(r["detectionDiffers"] or r["weakConflict"] for r in row["disputed"])
        print(f"round {row['round']}, {row['matched']} matched, {conflicts} conflicts")
    entries = unique((r["id"], r) for r in lines(out / "ids.jsonl"))
    report["direct"] = replay(src, entries, results, lambda label: pytest(src, out, label))
    path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    for row in report["direct"]:
        if row["variableTest"]:
            print(f"::warning::Variable direct result for {row['id']} in {row['variableTest']}")
    failed = [r for r in report["direct"] if not r["supportsSupercov"] and not r["variableTest"]]
    varying = sum(bool(r["variableTest"]) for r in report["direct"])
    print(f"{len(report['direct'])} distinct edits replayed, {varying} variable, "
          f"{len(failed)} unsupported or inconclusive")
    return int(bool(failed))


if __name__ == "__main__":
    sys.exit(main(Path(sys.argv[1]).resolve(), int(sys.argv[2]), Path(sys.argv[3]).resolve()))
