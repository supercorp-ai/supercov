"""coverage.py <project> <rounds> <out>: the suite with each coverage tool, in
rotated rounds on one machine. A tool's time is its run with the report written;
ours is instrumenting the copy, the run and the report."""

import json
import os
import pathlib
import re
import shutil
import statistics
import subprocess
import sys
import time

import projects

name, rounds, out = sys.argv[1], int(sys.argv[2]), pathlib.Path(sys.argv[3]).resolve()
skip = set(filter(None, os.environ.get("SKIP", "").split(",")))
here = pathlib.Path(__file__).resolve().parent
work = projects.directory(name)
source = projects.PROJECTS[name]["source"]
major = projects.PROJECTS[name]["phpunit"]
copy = projects.HOME / "copy" / name
parser = projects.HOME / "tools/infection/vendor/nikic/php-parser/lib"
out.mkdir(parents=True, exist_ok=True)


def phpunit(directory, argv, env, log):
    started = time.monotonic()
    done = subprocess.run(argv, cwd=directory, env=projects.environment(name, env), stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    seconds = time.monotonic() - started
    text = done.stdout.decode(errors="replace")
    (out / f"{log}.log").write_text(text[-20000:])
    tests = [line for line in re.sub(r"\x1b\[[0-9;]*m", "", text).splitlines() if line.startswith(("OK", "Tests:", "FAILURES", "ERRORS"))]
    return seconds, done.returncode, tests[-1] if tests else text[-300:]


def ours(mode):
    evidence = out / f"ours-{mode}"
    shutil.rmtree(evidence, ignore_errors=True)
    shutil.rmtree(copy, ignore_errors=True)
    evidence.mkdir()
    copy.parent.mkdir(exist_ok=True)
    started = time.monotonic()
    subprocess.run(["cp", "-al", work, copy], check=True)
    manifest = out / f"manifest-{mode}.json"
    subprocess.run(["php", here / "proto/instrument.php", copy, source, manifest, mode], check=True, stdout=subprocess.DEVNULL,
                   env=projects.environment(name, {"PHP_PARSER_LIB": str(parser)}))
    before = time.monotonic() - started
    env = projects.settings(name, "ours", auto_prepend_file=here / "proto/runtime.php") | {"SUPERCOV_EVIDENCE": str(evidence)}
    flag = "--extensions" if major == 9 else "--extension"
    seconds, code, tests = phpunit(copy, ["php", "vendor/bin/phpunit", flag, "SupercovExtension"], env, f"ours-{mode}")
    started = time.monotonic()
    report = subprocess.run(["python3", "-I", here / "report.py", manifest, evidence], check=True, stdout=subprocess.PIPE, text=True).stdout.strip()
    after = time.monotonic() - started
    return before + seconds + after, code, tests, {"instrument": before, "run": seconds, "report": after, "says": report}


commands = {tool: value for tool, value in projects.coverage_commands(name).items() if tool not in skip}
tools = [*commands, *(mode for mode in ("ours-statements", "ours-full") if mode not in skip)]
rows = []
for number in range(rounds):
    for tool in tools[number % len(tools):] + tools[: number % len(tools)]:
        # Path coverage takes minutes on the smallest project, so it runs once, at the end.
        if tool == "xdebug-paths" and number < rounds - 1 or tool.startswith("xdebug") and number >= int(os.environ.get("XDEBUG_ROUNDS", rounds)) > 0 and tool != "xdebug-paths":
            continue
        extra = {}
        if tool.startswith("ours-"):
            seconds, code, tests, extra = ours(tool[5:])
        else:
            argv, env, report = commands[tool]
            if report:
                (work / report).unlink(missing_ok=True)
                (work / report).parent.mkdir(exist_ok=True)
            seconds, code, tests = phpunit(work, argv, env, tool)
            if report:
                written = work / report
                metrics = re.findall(r"<metrics files=[^>]*>", written.read_text()) if written.exists() else []
                extra = {"report": metrics[-1] if metrics else "NONE"}
        rows.append({"round": number, "tool": tool, "seconds": round(seconds, 3), "exit": code, "tests": tests, **extra})
        print(json.dumps(rows[-1]), flush=True)
        (out / "coverage.json").write_text(json.dumps(rows, indent=1))
plain = statistics.median(row["seconds"] for row in rows if row["tool"] == "plain")
for tool in tools:
    times = [row["seconds"] for row in rows if row["tool"] == tool]
    if times:
        median = statistics.median(times)
        print(f"{tool:18} {median:8.2f} s  {median / plain:6.2f}x  +{median - plain:.2f} s  ({min(times):.2f} to {max(times):.2f}, {len(times)} runs)")
