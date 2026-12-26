"""Settles by hand every mutant the two tools disagree on.

    byhand.py <project> <mutants.json> <judge directory> <infection json> <out json>

The mutated file is Infection's own text, put in place of the original in a
plain copy of the project. Where the prototype names a test that fails, that
test runs with plain PHPUnit, without and with the mutant; otherwise the whole
suite does. Nothing of either tool is loaded.
"""

import collections
import concurrent.futures
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys

import projects

name = sys.argv[1]
mutants = {m["n"]: m for m in json.load(open(sys.argv[2]))}
judge = pathlib.Path(sys.argv[3])
listed = json.load(open(sys.argv[4]))["verdicts"]
here = pathlib.Path(__file__).resolve().parent
work = projects.directory(name)
major = projects.PROJECTS[name]["phpunit"]
detected = {"killed", "error", "errored", "timeout", "timeouted", "syntaxErrors"}
apart = []
for row in json.load(open(judge / "results.json"))["results"]:
    mutant = mutants[row["n"]]
    theirs = listed.get(mutant["id"])
    if theirs is None or theirs[0] in ("uncovered", "ignored"):
        continue
    if (row["v"] in detected) != (theirs[0] in detected):
        apart.append((mutant, row, theirs[0]))
where = projects.HOME / "byhand"
shutil.rmtree(where, ignore_errors=True)
(where / "files").mkdir(parents=True)
(where / "ids").write_text("\n".join(m["id"] for m, _, _ in apart))
env = projects.environment(name, {"INFECTION": str(projects.HOME / "tools/infection")})
print(subprocess.run(["php", here / "proto/byhand.php", work, projects.PROJECTS[name]["source"], where / "ids", where / "files", projects.PROJECTS[name].get("filter", "")],
                     env=env, check=True, capture_output=True, text=True).stdout.strip(), "for", len(apart), "disagreements")
slots = os.cpu_count() or 4
free = []
for slot in range(slots):
    subprocess.run(["cp", "-al", work, where / f"copy{slot}"], check=True)
    free.append(where / f"copy{slot}")


def phpunit(copy, tests):
    history = "--do-not-record-test-run-history" if major == 13 else "--do-not-cache-result"
    command = ["php", "vendor/bin/phpunit", history, "--stop-on-error", "--stop-on-failure", *tests]
    try:
        done = subprocess.run(command, cwd=copy, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=600)
    except subprocess.TimeoutExpired:
        return "hangs", ""
    text = re.sub(r"\x1b\[[0-9;]*m", "", done.stdout.decode(errors="replace"))
    if "No tests executed" in text:
        return "no tests", text[-300:]
    return ("passes" if done.returncode == 0 else "fails"), text[-700:]


def settle(item):
    mutant, row, theirs = item
    copy = free.pop()
    try:
        found = re.match(r"(.+?)::(\w+)", row["t"]) if row["v"] == "killed" else None
        tests = []
        if found:
            tests = ["--filter", f"/^{re.escape(found[1])}::{found[2]}( |#|$)/"]
        target = copy / mutant["file"]
        without = phpunit(copy, tests)
        if tests and without[0] != "passes":
            # It needs tests that run before it, so the whole suite decides.
            tests = []
            without = phpunit(copy, tests)
        target.unlink()
        shutil.copy(where / "files" / f"{mutant['id']}.php", target)
        with_it = phpunit(copy, tests)
        target.unlink()
        os.link(work / mutant["file"], target)
        return {"n": mutant["n"], "id": mutant["id"], "file": mutant["file"], "line": mutant["line"], "mutator": mutant["mutator"], "ours": row["v"],
                "test": row["t"], "infection": theirs, "without": without[0], "with": with_it[0], "says": with_it[1]}
    finally:
        free.append(copy)


with concurrent.futures.ThreadPoolExecutor(slots) as pool:
    results = list(pool.map(settle, apart))
json.dump(results, open(sys.argv[5], "w"), indent=1)
table = collections.Counter()
for row in results:
    if row["without"] != "passes" or row["with"] == "no tests":
        right = "not settled"
    else:
        right = "ours is right" if (row["with"] != "passes") == (row["ours"] in detected) else "Infection is right"
    row["right"] = right
    table[(row["ours"], row["infection"], right)] += 1
for (a, b, right), count in sorted(table.items()):
    print(f"  ours {a:8} Infection {b:10} {right:20} {count}")
for row in [r for r in results if r["right"] != "ours is right"][:20]:
    print("  -", row["n"], f"{row['file']}:{row['line']}", row["mutator"], "ours", row["ours"], row["test"][:140], "| Infection", row["infection"],
          "| by hand without", row["without"], "with", row["with"], repr(row["says"][-200:]))
json.dump(results, open(sys.argv[5], "w"), indent=1)
