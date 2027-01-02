"""Measure the same saved-run queries on one machine with both CLIs."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess as sp
import sys
import tempfile
import time

base, candidate = [Path(p).resolve(strict=True) for p in sys.argv[1:]]
tools = {"base": base, "candidate": candidate}
measure = sys.platform == "linux"
counts = [1, 20, 150] if measure else [1, 3]
rounds = 20 if measure else 2
questions = {
    "list": ["runs", "--json"],
    "summary": ["runs", "latest", "--json"],
    "tests": ["runs", "latest", "test", "", "--json", "--limit", "0"],
}
revision = "69efd3cc770ead273a06ad1788477b3092996d29"


def sha(data):
    return hashlib.sha256(data).hexdigest()


def ask(tool, root, question):
    start = time.perf_counter_ns() if measure else None
    raw = sp.check_output([tool, *questions[question]], cwd=root, timeout=90)
    cost = time.perf_counter_ns() - start if measure else None
    answer = json.loads(raw)
    assert answer["ok"] and answer["schemaVersion"] == 1
    return cost, sha(raw), answer


def generate(root, project):
    if project == "semver":
        target = "https://github.com/dtolnay/semver" if measure else os.environ["SEMVER"]
        sp.run(["git", "clone", "--quiet", "--no-local", "--depth", "1",
                "--branch", "1.0.23", target, root], check=True, timeout=75)
        assert sp.check_output(["git", "rev-parse", "HEAD"], cwd=root).decode().strip() == revision
        return ["cargo", "test", "--tests"], 34
    shutil.copytree(Path(__file__).resolve().parents[2] / "tests/compat/fixtures/javascript-node-test", root)
    return ["npm", "test"], 3


def process(project, root):
    command, count = generate(root, project)
    result = dict(command=command, ids=[], files=[], checkpoints=[], testCount=count)
    known = None
    for n in range(1, max(counts)+1):
        p = sp.run([base, "--", *command], cwd=root, capture_output=True, timeout=120)
        if p.returncode:
            raise RuntimeError(p.stderr.decode(errors="replace")[-800:])
        _, _, roster = ask(base, root, "tests")
        items = roster["data"]["tests"]
        assert len(items) == roster["pagination"]["total"] == count
        assert len({x["id"] for x in items}) == count
        assert all(x["outcome"] == "passed" for x in items)
        if known is None:
            known = items
        assert items == known
        current = roster["data"]["run"]
        assert current not in result["ids"]
        result["ids"].append(current)
        folder = root / ".supercov/runs" / current
        files = [folder / "run.json", folder / "evidence.raw.gz"]
        result["files"].append([sha(f.read_bytes()) for f in files])
        if n not in counts:
            continue
        print(project, n, flush=True)
        active = root / ".supercov/runs"
        for key in questions:
            with tempfile.TemporaryDirectory(dir=root.parent) as temp:
                scratch = Path(temp)
                for label in tools:
                    shutil.copytree(active, scratch / label)
                active.rename(scratch / "saved")
                try:
                    compare(root, key, scratch, result, known, count, n, current)
                finally:
                    (scratch / "saved").rename(active)
    verify(root / ".supercov/runs", result)
    result["roster"] = known
    return result


def compare(root, key, scratch, result, known, count, n, current):
    active = root / ".supercov/runs"
    original = indexes(scratch / "saved")
    assert all(indexes(scratch / label) == original for label in tools)
    expected = None
    costs = []
    initial = {}
    ready = {}
    for rep in range(-2, rounds):
        order = list(tools)
        if rep % 2:
            order.reverse()
        times = {}
        for label in order:
            copy = scratch / label
            copy.rename(active)
            try:
                elapsed, digest, answer = ask(tools[label], root, key)
            finally:
                active.rename(copy)
            if rep == -2:
                initial[label] = dict(ns=elapsed, rebuilt=changed(original, indexes(copy)))
            elif rep == -1:
                ready[label] = indexes(copy)
            if expected is None:
                expected = digest
            assert expected == digest
            data = answer["data"]
            if key == "list":
                assert answer["pagination"]["total"] == n
                shown = data["runs"]
                assert [row["id"] for row in shown] == result["ids"][::-1][:20]
                assert all(row["testExitCode"] == 0 for row in shown)
            elif key == "tests":
                assert data["tests"] == known and data["run"] == current
            else:
                assert data["run"] == current and data["testOutcomes"]["passed"] == count
            times[label] = elapsed
        if rep >= 0:
            costs.append(times)
    for label in tools:
        copy = scratch / label
        assert indexes(copy) == ready[label]
        verify(copy, result)
    result["checkpoints"].append(dict(total=n, key=key, sha=expected,
                                      ns=costs, initial=initial))


def indexes(root):
    return {f.parent.name: (f.stat().st_mtime_ns, sha(f.read_bytes()))
            for f in root.glob("*/query-index.v1.bin")}


def changed(before, after):
    return sum(before.get(run) != after.get(run) for run in before.keys() | after.keys())


def verify(directory, result):
    for run, digests in zip(result["ids"], result["files"], strict=True):
        folder = directory / run
        assert digests == [sha((folder / f).read_bytes()) for f in ["run.json", "evidence.raw.gz"]]


report = dict(binaries={k: sha(f.read_bytes()) for k, f in tools.items()},
              git=revision, rounds=rounds, projects={})
for project in ("node", "semver"):
    with tempfile.TemporaryDirectory() as work:
        report["projects"][project] = process(project, Path(work) / project)
Path("stores.json").write_text(json.dumps(report, indent=2) + "\n")
