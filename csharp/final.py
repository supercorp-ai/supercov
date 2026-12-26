#!/usr/bin/env python3
"""The prototype against the other tools on one machine.

  final.py <project> <out> coverage [rounds]     plain, coverlet, dotnet-coverage and ours in turns, in three situations
  final.py <project> <out> mutation [options]    ours and Stryker.NET from the same built state
"""
import json
import os
import subprocess
import sys
import time
from pathlib import Path

from proto import HERE, PROJECTS, Prototype, merge

name, out, mode = sys.argv[1], Path(sys.argv[2]).resolve(), sys.argv[3]
# The newest that fits: Humanizer holds Microsoft Testing Platform at 2.3.2.
COVERLET, DOTNET_COVERAGE = {"humanizer": "10.0.1"}.get(name, "10.1.1"), "18.12.0"
work = Path(os.environ.get("WORK", "work")).resolve()
project = PROJECTS[name]
mtp = project["platform"] == "mtp"
p = Prototype(name, out, work)
# Polly's test program understands the options of coverlet only as a program of the testing platform. The same for every tool.
properties = project.get("properties", "") if mode == "coverage" else ""
p.properties = properties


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
        # `dotnet test` does not run this one: its test program is started directly.
        build = "" if extra == "--no-build" else f"dotnet build {project['test']} -f {project['framework']} {properties} {extra} && "
        return f"{build}{project['direct']} {settings}".strip()
    target = f"--project {project['test']}" if mtp else project["test"]
    return f"dotnet test {target} -f {project['framework']} {extra} {settings}".strip()


def coverage():
    """Three situations: nothing to build, one library file edited, and a CI job: everything built from nothing, no build server running."""
    rounds = int(sys.argv[4]) if len(sys.argv) > 4 else 5
    p.prepare()
    at = {label: clone(label) for label in ("plain", "coverlet", "microsoft")}
    if mtp or "coverlet.collector" not in (at["coverlet"] / project["test"]).read_text():
        p.run("coverlet-add", f"dotnet add {project['test']} package {'coverlet.MTP' if mtp else 'coverlet.collector'} --version {COVERLET}", at["coverlet"])
    tools = work / "tools"
    p.run("install-dotnet-coverage", f"dotnet tool install dotnet-coverage --version {DOTNET_COVERAGE} --tool-path {tools}", work)
    for label in at:
        p.run(f"build-{label}", f"dotnet build {project['test']} -f {project['framework']} {properties}", at[label])
    # Once in two steps, to learn which build of a library for several frameworks the tests load.
    p.build()
    files = p.helper("coverage")["files"]
    built_in = p.capture / f"coverage.{Path(p.source).name}"
    settings = '-- DataCollectionRunSettings.DataCollectors.DataCollector.Configuration.Format=json,cobertura'
    # The same build with the rewrite inside.
    inside = (f"-p:CustomAfterMicrosoftCommonTargets={p.tools}/supercov.targets -p:SupercovOut={p.capture} -p:SupercovTools={p.tools} -p:SupercovTests={p.at / project['test']} "
              f"-p:SupercovMode=coverage -p:SupercovSource={p.at / project['source']} -p:SupercovServer={work}/helper.port")
    running = []

    def serve():
        """The rewriter that stays running, as the SDK's own compiler server does."""
        (work / "helper.port").unlink(missing_ok=True)
        running.append(subprocess.Popen(["dotnet", "exec", f"{p.tools}/helper/supercov-csharp.dll", "serve", f"{work}/helper.port", f"{p.tools}/Supercov.Runtime.dll", project["framework"]], stdout=(p.logs / f"server-{len(running)}.log").open("w"), stderr=subprocess.STDOUT))

    def stop():
        while running and running[-1].poll() is None:
            running[-1].kill()
            running[-1].wait()

    serve()
    edited = [f for f in sorted(files) if f.startswith(f"{p.at}/") and "/obj/" not in f][0]
    (p.at / Path(edited).relative_to(p.at)).open("a").write("\n// ready\n")
    p.run("build-ours", f"dotnet build {project['test']} -f {project['framework']} {properties} {inside}")

    def ours(label, command, cold=False):
        started = time.monotonic()
        if cold:
            serve()
        evidence = out / "evidence" / label
        # Numbers are given again on every build, so the count is only a first size.
        p.run(f"{label}-tests", command, env={"SUPERCOV_EVIDENCE": str(evidence), "SUPERCOV_PROBES": str(json.loads((built_in / "map.json").read_text())["map"]["next"] + 1000) if (built_in / "map.json").exists() else "100000"}, check=False)
        summary = merge(json.loads((built_in / "map.json").read_text()), evidence)
        (out / "summary-coverage.json").write_text(json.dumps(summary))
        p.note(label, round(time.monotonic() - started, 2), tests=summary["totals"]["tests"], failed=summary["totals"]["failed"], statements=summary["totals"]["statements"])

    def one(tool, mark, build, cold=False):
        extra = "" if build else "--no-build"
        label = f"{tool}-{mark}"
        if tool == "plain":
            p.run(label, test(extra), at["plain"], check=False)
        elif tool == "plain+quiet":
            # Our compile leaves out the analyzers: how much of the difference is that?
            p.run(label, test(f"{extra} -p:RunAnalyzers=false"), at["plain"], check=False)
        elif tool == "coverlet" and mtp:
            p.run(label, test(extra, f"{'' if project.get('direct') else '-- '}--coverlet --coverlet-output-format json --coverlet-output-format cobertura --results-directory {out}/coverlet/{mark}"), at["coverlet"], check=False)
        elif tool == "coverlet":
            p.run(label, test(extra, f'--collect "XPlat Code Coverage" --results-directory {out}/coverlet/{mark} {settings}'), at["coverlet"], check=False)
        elif tool == "microsoft":
            # A test program that is started directly is built first, outside the collector.
            first, _, last = test(extra).rpartition(" && ")
            p.run(label, f"""{first + " && " if first else ""}{tools}/dotnet-coverage collect -f cobertura -o {out}/microsoft/{mark}.xml "{last}" """, at["microsoft"], check=False)
        elif tool == "ours":
            ours(label, test(f"{extra} {inside}" if build else extra), cold)
        elif tool == "ours+tests":
            # The rewriter compiles the tests as well, so the SDK's compiler server never starts.
            ours(label, test(f"{extra} {inside} -p:SupercovAll=true"), cold)
        elif tool == "ours+rewrite":
            # The worst case: nothing to build, and no rewritten library kept from before.
            started = time.monotonic()
            p.run(f"{label}-helper", f"dotnet exec {p.tools}/helper/supercov-csharp.dll coverage {p.source} {p.tools}/Supercov.Runtime.dll {out}/again")
            ours(f"{label}-rest", test("--no-build"))
            p.note(label, round(time.monotonic() - started, 2))

    order = ["plain", "coverlet", "microsoft", "ours", "ours+rewrite"]
    for index in range(rounds + 1):
        mark = f"r{index}" if index else "cold"
        for tool in order if index % 2 else order[::-1]:
            one(tool, mark, False)
    place = {**at, "ours": p.at, "ours+tests": p.at, "plain+quiet": at["plain"]}
    file = Path(edited).relative_to(p.at)
    for index in range(rounds):
        for tool in order[:4] if index % 2 else order[:4][::-1]:
            with (place[tool] / file).open("a") as stream:
                stream.write(f"\n// edit {index}\n")
            one(tool, f"edit{index}", True)
    # Where the time of a build after an edit goes.
    for tool, extra in (("plain", ""), ("ours", inside)):
        with (place[tool] / file).open("a") as stream:
            stream.write("\n// profile\n")
        p.run(f"profile-{tool}", f"dotnet build {project['test']} -f {project['framework']} {properties} {extra} -clp:PerformanceSummary -v:quiet", place[tool], check=False)
    order[4:] = ["ours+tests", "plain+quiet"]
    for index in range(rounds - 1):
        for tool in order if index % 2 else order[::-1]:
            p.run(f"clean-{tool}-{index}", "git clean -xdfq", place[tool])
            p.run(f"restore-{tool}-{index}", f"dotnet restore {project['test']}", place[tool])
            stop()
            p.run(f"shutdown-{tool}-{index}", "dotnet build-server shutdown", place[tool])
            one(tool, f"ci{index}", True, cold=True)
    stop()


def mutation(options):
    p.prepare()
    p.run("build-cold", p.build_command)
    rounds = int(os.environ.get("ROUNDS", "3"))

    def ours(mark, workers, grow=True):
        started = time.monotonic()
        p.build(f"build-{mark}")
        p.helper("mutate", f"helper-{mark}")
        p.mutate(workers, mark, grow)
        p.note(f"ours-{mark}", round(time.monotonic() - started, 2), workers=workers)

    ours("r1", 4)
    settings = project["stryker"]
    environment = {**os.environ, "WORK": str(work)}
    subprocess.run([sys.executable, str(HERE / "bench.py"), name, str(out), "stryker", settings["runner"], *settings["options"], *options], env=environment)
    for index in range(2, rounds + 1):
        ours(f"r{index}", 4)
    ours("half", 2, grow=False)


coverage() if mode == "coverage" else mutation(sys.argv[4:])
