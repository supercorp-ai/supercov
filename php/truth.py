"""Every mutant's verdict by hand, with nothing of any mutation tool loaded.

    truth.py <project> <shard> <shards> <out.json>

The file Infection itself writes for the mutant takes the original's place in a
plain copy of the project, and the project's whole suite runs as its developers
run it, stopping at the first failure. A shard takes every n-th mutant.
"""

import collections
import concurrent.futures
import json
import os
import pathlib
import re
import resource
import shutil
import subprocess
import sys
import time

import projects

name, shard, shards, target = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), pathlib.Path(sys.argv[4])
project = projects.PROJECTS[name]
here, work, major = pathlib.Path(__file__).resolve().parent, projects.directory(name), project["phpunit"]
where = projects.HOME / "truth"
shutil.rmtree(where, ignore_errors=True)
(where / "files").mkdir(parents=True)
env = projects.environment(name, {"INFECTION": str(projects.HOME / "tools/infection")})
subprocess.run(["cp", "-al", work, where / "compiled"], check=True)
subprocess.run(["php", here / "proto/mutate.php", work, project["source"], where / "compiled", where / "mutants.json", project.get("filter", "")],
               env=env, check=True, stdout=subprocess.DEVNULL)
mutants = json.load(open(where / "mutants.json"))[shard::shards]
(where / "ids").write_text("\n".join(m["id"] for m in mutants))
print(subprocess.run(["php", here / "proto/byhand.php", work, project["source"], where / "ids", where / "files", project.get("filter", "")],
                     env=env, check=True, capture_output=True, text=True).stdout.strip(), flush=True)

runner = ["php", project.get("runner", "vendor/bin/phpunit"), "--order-by", "default", "--stop-on-defect",
          "--fail-on-risky", "--fail-on-warning", "--do-not-record-test-run-history" if major == 13 else "--do-not-cache-result"]
# The slow tests of diff only run for a mutant all its quick ones let through.
runs = [["--exclude-filter", "IntegrationTest"], ["--filter", "IntegrationTest"]] if name == "diff" else [[]]
slots = os.cpu_count() or 4
free = []
for slot in range(slots):
    subprocess.run(["cp", "-al", work, where / f"copy{slot}"], check=True)
    free.append(where / f"copy{slot}")


def suite(copy, limit):
    started = time.monotonic()
    for arguments in runs:
        process = subprocess.Popen([*runner, *arguments], cwd=copy, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, start_new_session=True,
                                   preexec_fn=lambda: resource.setrlimit(resource.RLIMIT_AS, (3 << 30, 3 << 30)))
        try:
            text, _ = process.communicate(timeout=limit)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, 9)
            process.communicate()
            return "hangs", "", time.monotonic() - started
        if process.returncode != 0:
            return "fails", re.sub(r"\x1b\[[0-9;]*m", "", text.decode(errors="replace"))[-500:], time.monotonic() - started
    return "passes", "", time.monotonic() - started


verdict, text, plain = suite(free[0], 900)
print(f"without a mutant: {verdict} in {plain:.1f} s {text}", flush=True)
assert verdict == "passes"
limit = max(20, 6 * plain)


def settle(mutant):
    copy = free.pop()
    path = copy / mutant["file"]
    try:
        path.unlink()
        shutil.copy(where / "files" / f"{mutant['id']}.php", path)
        verdict, text, took = suite(copy, limit)
        return {"n": mutant["n"], "id": mutant["id"], "file": mutant["file"], "line": mutant["line"], "mutator": mutant["mutator"],
                "by hand": verdict, "says": text, "s": round(took, 2)}
    finally:
        path.unlink(missing_ok=True)
        os.link(work / mutant["file"], path)
        free.append(copy)


started, results = time.monotonic(), []
with concurrent.futures.ThreadPoolExecutor(slots) as pool:
    for number, row in enumerate(pool.map(settle, mutants), 1):
        results.append(row)
        if number % 250 == 0:
            print(f"{number} of {len(mutants)} in {time.monotonic() - started:.0f} s", dict(collections.Counter(r["by hand"] for r in results)), flush=True)
            json.dump(results, open(target, "w"))
json.dump(results, open(target, "w"))
print(len(results), "mutants by hand in", round(time.monotonic() - started), "s:", dict(collections.Counter(r["by hand"] for r in results)))
