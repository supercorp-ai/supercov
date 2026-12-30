#!/usr/bin/env python3
"""The JVM mutation benchmark's results, one table: each project's (and
shard's) join with PIT and the times.

    python3 benchmarks/mutation-jvm/summarize.py <artifacts-dir>

<artifacts-dir> holds the run's artifacts as `actions/download-artifact`
merges them (.github/workflows/mutation-jvm.yml): <project>/<shard>/ for
each job's files.
"""
import collections
import json
import os
import pathlib
import statistics
import sys

root = pathlib.Path(sys.argv[1])
rows = collections.defaultdict(lambda: collections.Counter())
times = collections.defaultdict(lambda: collections.Counter())
categories = collections.defaultdict(collections.Counter)
profiles = collections.defaultdict(collections.Counter)
violations = []

# Older artifacts held only the final pair. Keep that table comparable
# and show the agreement and disputes of every timed round below it.
reports = list(root.glob("*/*/supercov-*.json"))
details = []
for job in json.loads(os.environ.get("JOBS", "[]")):
    shard = root / job["project"] / str(job["shard"])
    if not (shard / "rounds.json").exists() or not (shard / "times.jsonl").exists():
        raise SystemExit(f"{shard}: missing validated results")
for path in sorted(root.glob("*/*/rounds.json")):
    result = json.loads(path.read_text())
    for row in result["rounds"]:
        pair = path.parent / "rounds" / str(row["round"])
        label = str(pair.relative_to(root))
        details.append((label, row))
        if "matched" in row:
            joined = json.loads((pair / "supercov-pit.json").read_text())
            violations.extend((label, v) for v in joined["soundnessViolations"]["mutants"])
    reports.extend(pair.glob("supercov-*.json"))
    for tool, field in [("Supercov", "changed"), ("PIT", "pitChanged")]:
        if field in result and (tool != "PIT" or "matched" in result["rounds"][0]):
            changed = result[field]
            label = str(path.parent.relative_to(root))
            details.append((label, {"tool": tool, "changed": len(changed)}))
            for edit, statuses in changed.items():
                details.append((label, [tool, edit, statuses]))

for path in reports:
    name = path.name
    try:
        data = json.loads(path.read_text())
    except (ValueError, UnicodeDecodeError):
        continue
    # <project>/<shard>/<file>: a project's shards are summed.
    project = path.relative_to(root).parts[0]
    if name == "supercov-pit.json":
        if "pit" not in data:
            rows[project]["join failed"] += 1
            continue
        row = rows[project]
        row["pit"] += data["pit"]
        row["supercov"] += data["supercov"]
        row["matched"] += data["matched"]
        row["agree"] += data["agree"]
        row["violations"] += data["soundnessViolations"]["total"]
        row["only PIT"] += data["onlyPit"]["total"]
        row["only Supercov"] += data["onlySupercov"]["total"]
        for pair, count in data.get("notCompared", {}).items():
            row["not compared"] += count
        for category, mutators in data["onlyPit"]["byCategory"].items():
            categories[project][category] += sum(mutators.values())
        if path.parent.parent.name != "rounds":
            violations.extend((project, v) for v in data["soundnessViolations"]["mutants"])
    elif name == "supercov-strong.json":
        summary = data.get("summary", {})
        for key in ("killed", "timeout", "survived", "noCoverage", "error", "ran"):
            rows[project]["strong " + key] += summary.get(key, 0) or 0
        # Where the strong pass's time went: each JVM's summary and the
        # builds the engine started.
        for record in data.get("passes", []):
            if record.get("driver") == "jvm":
                for key, value in record.items():
                    if isinstance(value, (int, float)) and not isinstance(value, bool):
                        profiles[project]["jvm " + key] += value
                profiles[project]["jvm count"] += 1
            elif record.get("driver") == "jvm-builds":
                for build in record.get("builds", []):
                    kind = "retry" if build.get("retry") else "first"
                    profiles[project]["builds " + kind] += 1
                    profiles[project]["builds " + kind + " ms"] += build.get("ms", 0)

# Every round's times, both tools' on one machine: each shard's median of its
# rounds, a project's shards summed.
for path in root.rglob("times.jsonl"):
    project = path.relative_to(root).parts[0]
    rounds = collections.defaultdict(list)
    for line in filter(None, path.read_text().splitlines()):
        data = json.loads(line)
        if data["scenario"] == "supercov":
            rounds["measure"].append(data["measureMs"])
            rounds["strong"].append(data["strongMs"])
            rounds["total"].append(data["measureMs"] + data["strongMs"])
            profiles[project]["plain ms"] += data.get("plainMs", 0)
        else:
            rounds[data["scenario"]].append(data["ms"])
    for name, values in rounds.items():
        times[project][name] += statistics.median(values)
        profiles[project][name + " rounds s"] = " ".join(f"{value / 1000:.1f}" for value in values)

if details:
    print("Counts from the last round, times from all validated rounds. Each round follows the table.\n")
columns = ["pit", "supercov", "matched", "agree", "violations", "only PIT", "only Supercov",
           "not compared", "strong ran", "strong killed", "strong survived", "strong timeout",
           "strong error", "join failed"]
print("| project | " + " | ".join(columns) + " | PIT (s) | PIT matrix (s) | Supercov (s) | measured run (s) | strong pass (s) |")
print("|" + " --- |" * (len(columns) + 6))
for project in sorted(set(rows) | set(times)):
    row = rows[project]
    t = times[project]
    print(f"| {project} | " + " | ".join(str(row[c]) for c in columns)
          + f" | {t['pit'] / 1000:.0f} | {t['pit-matrix'] / 1000:.0f} | {t['total'] / 1000:.0f} | {t['measure'] / 1000:.0f} | {t['strong'] / 1000:.0f} |")
print()
for label, detail in details:
    print(label, json.dumps(detail))
for project, profile in sorted(profiles.items()):
    print("PROFILE", project, dict(profile))
print()
for project, counts in sorted(categories.items()):
    print(project, dict(counts))
print()
for project, violation in violations:
    print("VIOLATION", project, violation["id"], violation["status"], violation["pit"],
          violation.get("reason"), (violation.get("pitKillingTests") or [])[:2])
