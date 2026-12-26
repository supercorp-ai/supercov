#!/usr/bin/env python3
"""The prototype against the other tools on one machine.

  final.py <project> <out> coverage              plain, coverlet, dotnet-coverage and ours in turns; again after an edit
  final.py <project> <out> mutation [options]    ours and Stryker.NET from the same built state
"""
import json
import os
import subprocess
import sys
import time
from pathlib import Path

from proto import HERE, PROJECTS, Prototype, merge

COVERLET, DOTNET_COVERAGE = "10.1.1", "18.12.0"
name, out, mode = sys.argv[1], Path(sys.argv[2]).resolve(), sys.argv[3]
work = Path(os.environ.get("WORK", "work")).resolve()
project = PROJECTS[name]
mtp = project["platform"] == "mtp"
p = Prototype(name, out, work)


def timed(label, action):
    started = time.monotonic()
    code = action()
    p.note(label, round(time.monotonic() - started, 2), **({"exit": code} if code else {}))


def clone(label):
    at = work / label
    p.run(f"clone-{label}", f"git clone -q {project['repo']} {at} && git -C {at} checkout -q {project['sha']}", work)
    return at


def test(extra="", settings=""):
    if project.get("direct"):
        return f"{project['direct']} {settings.removeprefix('-- ')}".strip()
    target = f"--project {project['test']}" if mtp else project["test"]
    return f"dotnet test {target} -f {project['framework']} {extra} {settings}".strip()


def coverage():
    rounds = int(os.environ.get("ROUNDS", "5"))
    p.prepare()
    at = {label: clone(label) for label in ("plain", "coverlet", "microsoft")}
    if not mtp and "coverlet.collector" not in (at["coverlet"] / project["test"]).read_text():
        p.run("coverlet-add", f"dotnet add {project['test']} package coverlet.collector --version {COVERLET}", at["coverlet"])
    tools = work / "tools"
    p.run("install-dotnet-coverage", f"dotnet tool install dotnet-coverage --version {DOTNET_COVERAGE} --tool-path {tools}", work)
    for label in at:
        p.run(f"build-{label}", f"dotnet build {project['test']} -f {project['framework']}", at[label])
    p.build()
    map_ = p.helper("coverage")
    results = '-- DataCollectionRunSettings.DataCollectors.DataCollector.Configuration.Format=json,cobertura'

    def ours(label, build, rewrite):
        started = time.monotonic()
        if build:
            p.build(f"{label}-build")
        if rewrite:
            p.helper("coverage", f"{label}-helper")
        evidence = out / "evidence" / label
        next_ = json.loads((out / "coverage" / "map.json").read_text())
        p.run(f"{label}-tests", p.test_command(), env={"SUPERCOV_EVIDENCE": str(evidence), "SUPERCOV_PROBES": str(next_["map"]["next"])}, check=False)
        summary = merge(next_, evidence)
        (out / "summary-coverage.json").write_text(json.dumps(summary))
        p.note(label, round(time.monotonic() - started, 2), tests=summary["totals"]["tests"], failed=summary["totals"]["failed"])

    def one(tool, mark, build):
        extra = "" if build else "--no-build"
        label = f"{tool}-{mark}"
        if tool == "plain":
            p.run(label, test(extra), at["plain"], check=False)
        elif tool == "coverlet" and not mtp:
            p.run(label, test(extra, f'--collect "XPlat Code Coverage" --results-directory {out}/coverlet/{mark} {results}'), at["coverlet"], check=False)
        elif tool == "microsoft":
            p.run(label, f'{tools}/dotnet-coverage collect -f cobertura -o {out}/microsoft/{mark}.xml "{test(extra)}"', at["microsoft"], check=False)
        elif tool == "ours":
            ours(label, build, build)
        elif tool == "ours+rewrite":
            ours(label, False, True)

    order = ["plain", "coverlet", "microsoft", "ours", "ours+rewrite"]
    for index in range(rounds + 1):
        mark = f"r{index}" if index else "cold"
        for tool in order if index % 2 else order[::-1]:
            one(tool, mark, False)
    # The same again with one library file changed before every run: build, measure, report.
    if project.get("direct"):
        return
    file = sorted(Path(f) for f in map_["files"] if "/obj/" not in f and ".generated/" not in f)[0]
    inside = file.relative_to(p.at)
    for index in range(4):
        for tool in order[:4] if index % 2 else order[:4][::-1]:
            where = p.at if tool == "ours" else at[tool]
            with (where / inside).open("a") as stream:
                stream.write(f"\n// edit {index}\n")
            one(tool, f"edit{index}", True)


def mutation(options):
    p.prepare()
    p.run("build-plain", f"dotnet build {project['test']} -f {project['framework']}")
    rounds = int(os.environ.get("ROUNDS", "3"))

    def ours(mark, workers):
        started = time.monotonic()
        p.build(f"build-{mark}")
        p.helper("mutate", f"helper-{mark}")
        p.mutate(workers, mark)
        p.note(f"ours-{mark}", round(time.monotonic() - started, 2), workers=workers)

    ours("r1", 4)
    settings = project["stryker"]
    environment = {**os.environ, "WORK": str(work)}
    subprocess.run([sys.executable, str(HERE / "bench.py"), name, str(out), "stryker", settings["runner"], *settings["options"], *options], env=environment)
    for index in range(2, rounds + 1):
        ours(f"r{index}", 4)
    ours("half", 2)


coverage() if mode == "coverage" else mutation(sys.argv[4:])
