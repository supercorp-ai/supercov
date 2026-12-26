"""mutation.py <project> <rounds> <out> <tool>...: the prototype and Infection on
one machine, in rotated rounds, then their verdicts side by side.

Tools: ours, ours-covers (only the tests that declare to cover the mutant's
line, as PHPUnit credits them), ours-no-fork (a new process for each mutant), default (Infection as it comes), covering
(Infection with --only-covering-test-cases), and those two with `phar-` in
front (with PHPUnit's archive instead of the project's PHPUnit). Each total starts from nothing and holds one
coverage run: PCOV's for Infection, the prototype's own for the prototype.
Rounds can be split over machines, each with every tool: FIRST is this one's number.
"""

import collections
import json
import os
import pathlib
import re
import statistics
import subprocess
import sys

name, rounds, out, tools = sys.argv[1], int(sys.argv[2]), pathlib.Path(sys.argv[3]).resolve(), sys.argv[4:]
here = pathlib.Path(__file__).resolve().parent
out.mkdir(parents=True, exist_ok=True)
rows = []


def times(path):
    steps = []
    for line in path.read_text().splitlines():
        found = re.match(r"(\S+) ([\d.]+) s wall", line)
        if found:
            steps.append((found[1], float(found[2])))
    return steps


for number in range(rounds):
    turn = (number + int(os.environ.get("FIRST", 0))) % len(tools)
    for tool in tools[turn:] + tools[:turn]:
        where = out / f"{tool}-{number}"
        where.mkdir()
        mode = tool.removeprefix("phar-")
        script = [here / "mutants.sh", name] if tool.startswith("ours") else [here / "infection.sh", name, mode]
        extra = {"COVERS": "1"} if tool == "ours-covers" else {"SUPERCOV_NO_FORK": "1"} if tool == "ours-no-fork" else {"SUPERCOV_ORDER": "narrow"} if tool == "ours-narrow" else {"SUPERCOV_GC": "off"} if tool == "ours-no-gc" else {"PHAR": "1"} if tool != mode else {}
        with open(where / "script.log", "wb") as log:
            subprocess.run(script, env={**os.environ, "OUT": str(where), **extra}, stdout=log, stderr=log)
        steps = times(where / "times.txt")
        rows.append({"round": number, "tool": tool, "seconds": round(sum(s for _, s in steps), 2), "steps": steps})
        print(json.dumps(rows[-1]), flush=True)
        (out / "mutation.json").write_text(json.dumps(rows, indent=1))

print(f"\n{name}")
for tool in tools:
    totals = [row["seconds"] for row in rows if row["tool"] == tool]
    steps = collections.defaultdict(list)
    for row in rows:
        if row["tool"] == tool:
            each = collections.defaultdict(float)
            for step, seconds in row["steps"]:
                each[step] += seconds
            for step, seconds in each.items():
                steps[step].append(seconds)
    print(f"  {tool:9} median {statistics.median(totals):8.1f} s ({min(totals):.1f} to {max(totals):.1f}, {len(totals)} runs): "
          + ", ".join(f"{step} {statistics.median(values):.1f}" for step, values in steps.items()))


def ours(tool, number):
    where = out / f"{tool}-{number}"
    ids = {m["n"]: m["id"] for m in json.loads((where / "mutants.json").read_text())}
    return {ids[row["n"]]: row["v"] for row in json.loads((where / "judge/results.json").read_text())["results"]}


def infection(tool, number):
    return {key: row[0] for key, row in json.loads((out / f"{tool}-{number}" / f"{tool.removeprefix('phar-')}.json").read_text())["verdicts"].items()}


detected = {"killed", "error", "errored", "timeout", "timeouted", "syntaxErrors"}
for tool in tools:
    read = lambda number, tool=tool: (ours if tool.startswith("ours") else infection)(tool, number)
    try:
        first = read(0)
        print(f"  {tool} verdicts, round 1: {dict(collections.Counter(first.values()))}")
        for number in range(1, rounds):
            other = read(number)
            moved = [k for k in first if (first[k] in detected) != (other.get(k, "") in detected)]
            print(f"  {tool} round {number + 1} against round 1: {len(moved)} mutants detected in one and not in the other")
    except (OSError, ValueError) as error:
        print(f"  {tool}: {error}")
for mine in [tool for tool in tools if tool.startswith("ours")]:
    for tool in [tool for tool in tools if not tool.startswith("ours")]:
        print(f"\n{mine} against Infection ({tool})", flush=True)
        files = [out / f"{mine}-0/mutants.json", out / f"{mine}-0/judge", out / f"{tool}-0" / f"{tool.removeprefix('phar-')}.json"]
        subprocess.run([sys.executable, here / "compare_mutants.py", *files, "0"])
        subprocess.run([sys.executable, here / "byhand.py", name, *files, out / f"byhand-{mine}-{tool}.json"])
