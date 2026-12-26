#!/usr/bin/env python3
"""Who is right about a mutant: the change made in the source, the project's own `dotnet test`, no tool involved.

  truth.py <project> <out>      reads truth.json: {project: [{file, at: [line, column, line, column], text, note}]}
"""
import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
name, out, work = sys.argv[1], Path(sys.argv[2]).resolve(), Path(os.environ.get("WORK", "work")).resolve()
project = json.loads((HERE / "projects.json").read_text())[name]
out.mkdir(parents=True, exist_ok=True)
work.mkdir(parents=True, exist_ok=True)
at = work / "truth"
os.environ.update(DOTNET_CLI_TELEMETRY_OPTOUT="1", DOTNET_NOLOGO="1")
subprocess.run(f"git clone -q {project['repo']} {at} && git -C {at} checkout -q {project['sha']}", shell=True, check=True)
target = f"--project {project['test']}" if project["platform"] == "mtp" else project["test"]
# Some projects stop on a warning; a mutant that only causes one still has to be tried.
quiet = "-p:TreatWarningsAsErrors=false -p:WarningsAsErrors= -p:CodeAnalysisTreatWarningsAsErrors=false"
command = f"dotnet test {target} -f {project['framework']} {quiet}"
if project.get("direct"):
    command = f"dotnet build {project['test']} -f {project['framework']} {quiet} && {project['direct']}"


def test(label):
    started = time.monotonic()
    done = subprocess.run(["timeout", str(limit), "bash", "-c", command], cwd=at, capture_output=True, text=True)
    text = done.stdout + done.stderr
    (out / f"{label}.log").write_text(text)
    failed = sorted(set(re.findall(r"(?m)^\s*(?:Failed |failed )(\S.*?)(?: \[[^\]]*\]| \([^)]*\))?$", text)))
    errors = sorted(set(re.findall(r"error (?:CS|xUnit|CA|IDE|SA|S)\w*\d+: .{0,120}", text)))[:3]
    return {"exit": done.returncode, "seconds": round(time.monotonic() - started, 1), "failed": failed[:12], "count": len(failed), "compile errors": errors}


limit = 1200
rows = [{"note": "no change", **test("unchanged-1")}, {"note": "no change", **test("unchanged-2")}]
print(json.dumps(rows, indent=1), flush=True)
# Three times the plain run: a mutant that hangs the tests is caught by them, as every tool counts it.
limit = 3 * rows[0]["seconds"] + 60
agree = 0
for index, change in enumerate(json.loads((HERE / "truth.json").read_text())[name]):
    file = at / change["file"]
    kept = file.read_bytes()
    text = kept.decode("utf-8-sig")
    lines = text.split("\n")
    start = sum(len(l) + 1 for l in lines[:change["at"][0] - 1]) + change["at"][1] - 1
    end = sum(len(l) + 1 for l in lines[:change["at"][2] - 1]) + change["at"][3] - 1
    file.write_text(text[:start] + change["text"] + text[end:], encoding="utf-8", newline="")
    result = {**change, "was": text[start:end], **test(f"change-{index}"), }
    # A second run tells a failing test from a flaky one.
    if result["count"] or result["exit"]:
        result["again"] = test(f"change-{index}-again")
    file.write_bytes(kept)
    result["truth"] = "Survived" if result["exit"] == 0 or result.get("again", {}).get("exit") == 0 else "Compile error" if result["compile errors"] and not result["count"] else "Killed"
    detected = {"Killed": "Killed", "Timeout": "Killed", "Crash": "Killed"}.get(change["expect"], change["expect"])
    result["agrees"] = detected == result["truth"]
    agree += result["agrees"]
    rows.append(result)
    print(f"{'same' if result['agrees'] else 'DIFFERENT'}: ours {change['expect']}, truth {result['truth']}", json.dumps(result), flush=True)
(out / "truth.json").write_text(json.dumps(rows, indent=1))
print(f"{agree} of {len(rows) - 2} the same")
