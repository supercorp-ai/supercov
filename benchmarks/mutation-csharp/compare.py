#!/usr/bin/env python3
"""compare.py <supercov> <project> <out> : a project's mutants with Supercov
and with Stryker.NET, one after the other on this machine, each in a clone of
its own. Joins their verdicts by exact source edit, then writes each mutant
they disagree on into the source and runs the project's own tests on it.
"""
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from collections import Counter
from pathlib import Path

from export import export_edits
from verdicts import (
    COMMENT, compare, edited, in_directory, replay, selected_results, stryker_rows, test_counts, trx_cases, verdicts,
)

STRYKER = "5.2.0"
supercov, name, out = str(Path(sys.argv[1]).resolve()), sys.argv[2], Path(sys.argv[3]).resolve()
project = json.loads((Path(__file__).parent / "projects.json").read_text())[name]
source_only = os.environ.get("SUPERCOV_BENCH_SOURCE_ONLY") == "true"
prefix = str(Path(project["source"]).parent) + "/"
work = Path(os.environ.get("RUNNER_TEMP", "/tmp")) / "mutation-csharp" / name
out.mkdir(parents=True, exist_ok=True)
work.mkdir(parents=True)
os.environ.update(DOTNET_CLI_TELEMETRY_OPTOUT="1", DOTNET_NOLOGO="1", NO_COLOR="1")


def clone(label):
    """The whole history: a project's version tool reads it."""
    at = work / label
    subprocess.run(["git", "clone", "-q", project["repo"], str(at)], check=True)
    subprocess.run(["git", "checkout", "-q", project["sha"]], cwd=at, check=True)
    return at


def leave_out(at):
    for file, lines in project.get("leaveOut", {}).items():
        text = (at / file).read_text(encoding="utf-8-sig").splitlines(True)
        (at / file).write_text("".join(line for line in text if not re.search(lines, line)))


def timed(label, command, at, **env):
    begun = time.monotonic()
    code = subprocess.run(command, cwd=at, env={**os.environ, **env}).returncode
    seconds = round(time.monotonic() - begun, 1)
    print(f"{name}: {label}: {seconds} s, exit {code}", flush=True)
    with (out / "times.jsonl").open("a") as log:
        print(json.dumps({"command": label, "seconds": seconds, "exit": code}), file=log)
    if code:
        sys.exit(f"{name}: {label} failed, no speed comparison")
    return seconds


target = ["--project", project["test"]] if project["platform"] == "mtp" else [project["test"]]
test = ["dotnet", "test", *target, "-f", project["framework"]]
# Pass the same selection to Supercov, Stryker and the independent replay.
selection = project.get("filter")
if selection:
    test.extend(["--filter", selection])


def with_supercov():
    at = clone("supercov")
    leave_out(at)
    seconds = []
    rounds = []
    outcomes = []
    scope = []
    listing = [supercov, "runs", "latest", "mutants", "--format", "jsonl"]
    for suffix in ("-first", ""):
        measured = timed("Supercov measures", [supercov, "--", *test], at, SUPERCOV_MUTANTS="1")
        command = [supercov, "runs", "latest", "mutants", "test"]
        cost = 0
        if source_only:
            start = time.monotonic()
            plan = subprocess.check_output(listing, cwd=at)
            files, expected = in_directory(plan, prefix)
            command.extend(item for file in files for item in ("--file", file))
            cost = time.monotonic() - start
            scope.append({"files": files, "listed": len(plan.splitlines()), "selected": len(expected), "seconds": cost})
        tried = timed("Supercov tries its mutants", command, at)
        seconds.append(round(measured + cost + tried, 1))
        listed = subprocess.check_output(listing, cwd=at)
        if source_only:
            listed = selected_results(listed, prefix, expected)
        (out / f"supercov{suffix}.jsonl").write_bytes(listed)
        rounds.append(verdicts(listed))
        result = subprocess.check_output([supercov, "runs", "latest", "--json"], cwd=at)
        data = json.loads(result)["data"]
        if not data["valid"] or data["stale"] or data["testExitCode"] != 0 or data["measurement"]["evidenceCorruptions"]:
            raise ValueError(f"{name}: invalid coverage run")
        outcomes.append(data["testOutcomes"])
    first, again = rounds
    return seconds, first, again, outcomes, scope


def annotate(at):
    """Stryker.NET needs a comment on each method that a source generator
    copies: its own switches do not compile in the copy."""
    for source in (at / project["source"]).parent.rglob("*.cs"):
        text = source.read_bytes().decode("utf-8-sig")
        if COMMENT in text:
            raise ValueError(f"benchmark comment already present in {source}")
        mark = rf"\1{COMMENT}\n\1\2"
        marked = re.sub(r"(?m)^([ \t]*)(\[Zomp\.SyncMethodGenerator)", mark, text)
        if marked != text:
            source.write_text(marked, encoding="utf-8")


def with_stryker():
    at, tools, settings = clone("stryker"), work / "tools", project["stryker"]
    if settings["annotate"]:
        annotate(at)
    install = ["dotnet", "tool", "install", "dotnet-stryker", "--version", STRYKER, "--tool-path", str(tools)]
    subprocess.run(install, check=True)
    command = [
        str(tools / "dotnet-stryker"),
        *("--project", Path(project["source"]).name, "--target-framework", project["framework"]),
        *("-r", "json", "--output", str(out / "stryker"), "--test-runner", settings["runner"]),
        *(["--concurrency", str(settings["concurrency"])] if "concurrency" in settings else []),
        *(["--test-case-filter", selection] if selection else []),
        *settings["options"],
    ]
    seconds = timed("Stryker.NET", command, (at / project["test"]).parent, **settings["environment"])
    report = json.loads(next((out / "stryker").rglob("mutation-report.json")).read_text())
    rows = []
    for file, entry in report["files"].items():
        # A path of the clone, whole or from its root on.
        file = os.path.relpath(file, at) if os.path.isabs(file) else file
        if source_only and not os.path.normpath(file).startswith(prefix):
            raise ValueError(f"Stryker.NET reported {file} outside {prefix}")
        rows.extend(stryker_rows(file, entry, settings["annotate"]))
    return seconds, rows, report


def plain(at, expected, control=None):
    """Ask VSTest for case identities in addition to the counts on the console."""
    with tempfile.TemporaryDirectory() as temp:
        report = None
        command = test
        if project["platform"] == "vstest":
            report = Path(temp) / "result.trx"
            command = [*test, "--logger", "trx;LogFileName=result.trx", "--results-directory", temp]
        ran = subprocess.run(command, cwd=at, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        verdict = replay(ran.returncode, ran.stdout, expected, report, control)
        if control is None and report is not None and verdict == "survived":
            control = trx_cases(report)[0]
        return verdict, control


def by_hand(disagreements, expected):
    at = clone("by-hand")
    leave_out(at)
    verdict, control = plain(at, expected)
    if verdict != "survived":
        sys.exit(f"{name}: its tests fail as they are")
    for row in disagreements:
        place = row["place"]
        file, line, column, _, _ = place
        ours = next(iter(row["disagreedIn"].values()))
        theirs = row["stryker"]
        path = at / file
        own = path.read_bytes()
        try:
            path.write_bytes(edited(own, place, row["original"], row["replacement"]))
            truth, _ = plain(at, expected, control)
        finally:
            path.write_bytes(own)
        print(f"{name}: by hand {truth}, Supercov {ours}, Stryker.NET {theirs}: {file}:{line}:{column}", flush=True)
        is_ours = None if truth == "does not compile" else truth == ours
        yield {**row, "byHand": truth, "isSupercovs": is_ours, "supercov": ours}


times, ours, again, outcomes, scope = with_supercov()
stryker_time, theirs, report = with_stryker()
# Room for the last clone, on a runner's small disk.
shutil.rmtree(work / "stryker")
edits = export_edits(work / "supercov", out / "edits.jsonl")
(first, repeated), pairs, ambiguous, differ = compare(ours, again, theirs, edits)
with (out / "pairs.jsonl").open("w") as log:
    for row in pairs:
        print(json.dumps(row), file=log)
summary = {
    "project": name,
    "scope": prefix if source_only else "full",
    "selection": scope,
    "filter": selection,
    "tests": test_counts(outcomes, report),
    "changedOnRepeat": [
        {"id": key, "first": status, "again": again[key]} for key, status in ours.items() if status != again[key]
    ],
    "seconds": {"supercov": times, "stryker": stryker_time},
    "supercov": Counter(ours.values()),
    "stryker": Counter(row[3] for row in theirs),
    "sharedEdits": len(pairs),
    "multipleReplacements": sorted(key for key in ours if len(edits[key]) > 1),
    "ambiguousEdits": ambiguous,
    **first,
    "repeat": repeated,
    "byHand": list(by_hand(differ, outcomes[0])) if differ else [],
}
(out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
summary["byHand"] = Counter(row["byHand"] for row in summary["byHand"])
print(json.dumps(summary))
