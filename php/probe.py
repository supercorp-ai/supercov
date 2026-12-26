"""Whether each tool works on a project at all, and what it reports."""

import json
import pathlib
import re
import shutil
import subprocess
import sys
import time

import projects

name = sys.argv[1]
root = projects.directory(name)
out = pathlib.Path("out").resolve()
out.mkdir(exist_ok=True)
rows = []


def run(label, argv, extra, report, limit):
    reports = root / ".reports"
    shutil.rmtree(reports, ignore_errors=True)
    reports.mkdir()
    started = time.monotonic()
    try:
        done = subprocess.run(argv, cwd=root, env=projects.environment(name, extra), capture_output=True,
                              text=True, errors="replace", timeout=limit)
        code, text = done.returncode, done.stdout + done.stderr
    except subprocess.TimeoutExpired as error:
        code, text = "timeout", (error.stdout or b"").decode(errors="replace")
    seconds = time.monotonic() - started
    (out / f"{label}.log").write_text(text)
    row = {"label": label, "seconds": round(seconds, 2), "exit": code}
    phpunit = re.search(r"Time: ([\d:.]+), Memory: ([\d.]+ \w+)", text)
    if phpunit:
        row["phpunit"] = phpunit.group(1)
    summary = re.search(r"^(OK.*|Tests: .*)$", text, re.M)
    if summary:
        row["tests"] = summary.group(1)
    if report:
        path = root / report
        row["report"] = path.stat().st_size if path.exists() else 0
        if path.exists():
            shutil.copy(path, out / path.name)
            metrics = re.findall(r"<metrics files=[^>]*>", path.read_text())
            if metrics:
                row["metrics"] = metrics[-1]
    rows.append(row)
    print(json.dumps(row), flush=True)
    if code not in (0,) or (report and not row.get("report")):
        print(text[-3000:], flush=True)


commands = projects.coverage_commands(name)
paths = commands.pop("xdebug-paths")
for label, (argv, extra, report) in commands.items():
    run(label, argv, extra, report, 600)
projects.infection_config(name)
argv, extra = projects.infection_command(name, "--dry-run", f"--logger-summary-json={out}/infection-dry.json")
run("infection-dry", argv, extra, None, 900)
summary = out / "infection-dry.json"
print(summary.read_text() if summary.exists() else "no Infection summary")
argv, extra, report = paths
run("xdebug-paths", argv, extra, report, 900)
(out / "probe.json").write_text(json.dumps(rows, indent=1))
