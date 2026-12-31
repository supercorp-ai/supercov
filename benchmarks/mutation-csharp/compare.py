#!/usr/bin/env python3
"""compare.py <supercov> <project> <out> : a project's mutants with Supercov
and with Stryker.NET, one after the other on this machine, each in a clone of
its own. Joins their verdicts by place and operator, then writes each mutant
they disagree on into the source and runs the project's own tests on it.
"""
import json
import os
import re
import shutil
import subprocess
import sys
import time
from collections import Counter
from pathlib import Path

from verdicts import COMMENT, FOUND, compare, edited, replay, stryker_rows, test_counts, verdicts

STRYKER = "5.2.0"
supercov, name, out = str(Path(sys.argv[1]).resolve()), sys.argv[2], Path(sys.argv[3]).resolve()
project = json.loads((Path(__file__).parent / "projects.json").read_text())[name]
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
    for suffix in ("-first", ""):
        measured = timed("Supercov measures", [supercov, "--", *test], at, SUPERCOV_MUTANTS="1")
        tried = timed("Supercov tries its mutants", [supercov, "runs", "latest", "mutants", "test"], at)
        seconds.append(round(measured + tried, 1))
        listed = subprocess.run(
            [supercov, "runs", "latest", "mutants", "--format", "jsonl"], cwd=at, stdout=subprocess.PIPE, check=True
        ).stdout
        (out / f"supercov{suffix}.jsonl").write_bytes(listed)
        rounds.append(verdicts(listed))
        result = subprocess.check_output([supercov, "runs", "latest", "--json"], cwd=at)
        data = json.loads(result)["data"]
        if not data["valid"] or data["stale"] or data["testExitCode"] != 0 or data["measurement"]["evidenceCorruptions"]:
            raise ValueError(f"{name}: invalid coverage run")
        outcomes.append(data["testOutcomes"])
    first, again = rounds
    return seconds, first, again, outcomes


def annotate(at):
    """Stryker.NET needs a comment on each method that a source generator
    copies: its own switches do not compile in the copy."""
    for source in (at / project["source"]).parent.rglob("*.cs"):
        text = source.read_text(encoding="utf-8-sig")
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
        rows.extend(stryker_rows(file, entry, settings["annotate"]))
    return seconds, rows, report


def by_hand(disagreements, expected):
    at = clone("by-hand")
    leave_out(at)
    original = subprocess.run(test, cwd=at, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    if replay(original.returncode, original.stdout, expected) != "survived":
        sys.exit(f"{name}: its tests fail as they are")
    for ((place, kind), _, (_, code, theirs)), rounds in disagreements.items():
        ours = next(iter(rounds.values()))
        file, line, column, end_line, end_column = place
        path = at / file
        own = path.read_bytes()
        try:
            path.write_bytes(edited(own, place, code))
            ran = subprocess.run(test, cwd=at, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        finally:
            path.write_bytes(own)
        truth = replay(ran.returncode, ran.stdout, expected)
        print(f"{name}: by hand {truth}, Supercov {ours}, Stryker.NET {theirs}: {file}:{line}:{column} {kind}", flush=True)
        is_ours = truth == ("killed" if ours in FOUND else "survived")
        yield {"place": place, "operator": kind, "byHand": truth, "isSupercovs": is_ours, "supercov": ours, "stryker": theirs,
               "disagreedIn": rounds}


times, ours, again, outcomes = with_supercov()
stryker_time, theirs, report = with_stryker()
from export import export_edits
edits = export_edits(work / "supercov", out / "edits.jsonl")
missing = sorted(ours.keys() - edits.keys())
print(f"{name} compiler edits {len(edits)}, timed {len(ours)}, missing {len(missing)}", flush=True)
if missing:
    raise ValueError(f"missing compiler edits: {missing[:3]}")
# Room for the last clone, on a runner's small disk.
shutil.rmtree(work / "stryker")
(first, repeated), differ = compare(ours, again, theirs)
summary = {
    "project": name,
    "filter": selection,
    "tests": test_counts(outcomes, report),
    "changedOnRepeat": [
        {"id": key, "first": status, "again": again[key]} for key, status in ours.items() if status != again[key]
    ],
    "seconds": {"supercov": times, "stryker": stryker_time},
    "supercov": Counter(ours.values()),
    "stryker": Counter(row[3] for row in theirs),
    **first,
    "repeat": repeated,
    "byHand": list(by_hand(differ, outcomes[0])) if differ else [],
}
(out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
summary["byHand"] = f"{sum(row['isSupercovs'] for row in summary['byHand'])} of {len(differ)} as Supercov said"
print(json.dumps(summary))
