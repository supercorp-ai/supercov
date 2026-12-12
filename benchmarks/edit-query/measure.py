"""Measure Supercov invocation through its first line query on the pinned defu suite."""

import json
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from time import perf_counter

root = Path(sys.argv[1])
out = Path(sys.argv[2])
out.mkdir()
repeat = int(sys.argv[3])
source = Path("src/defu.ts")
test = Path("test/defu.test.ts")
package = ["pnpm", "exec", "vitest", "run"]
direct = ["./node_modules/.bin/vitest", "run"]
timings = []


def measured(directory, command, name, line=33):
    def invoke(args):
        result = subprocess.run(args, cwd=directory, text=True, capture_output=True)
        if result.returncode:
            raise RuntimeError(f"{args} failed: {result.stdout}\n{result.stderr}")
        return result

    start = perf_counter()
    run = invoke(["supercov", "--", *command])
    measured_at = perf_counter()
    query = invoke(["supercov", "runs", "latest", "line", f"src/defu.ts:{line}", "--json"])
    end = perf_counter()
    log = run.stdout + run.stderr
    (out / f"{name}.log").write_text(log)
    payload = json.loads(query.stdout)
    assert payload["ok"], payload
    answer = payload["data"]
    (out / f"{name}.json").write_text(json.dumps(answer, indent=2))
    phases = re.findall(r"(\w+)=([\d.]+)ms", log)
    timings.append(dict(name=name, measureMs=(measured_at-start)*1000,
                        queryMs=(end-measured_at)*1000, totalMs=(end-start)*1000,
                        phasesMs={k: float(v) for k,v in phases}))
    (out / "timings.json").write_text(json.dumps(timings, indent=2))
    if name.startswith("source-") and not name.endswith("-seed"):
        archives = list((directory / ".supercov/runs" / answer["run"]).glob("evidence.raw.gz"))
        if archives:
            shutil.copyfile(archives[0], out / f"{name}.raw.gz")
    run_id = answer.pop("run")
    if "assess" in answer.get("assertions", {}):
        answer["assertions"]["assess"] = answer["assertions"]["assess"].replace(run_id, "<run>")
    return answer


def edit(directory, scenario):
    if scenario == "test":
        with (directory / test).open("a") as f:
            f.write('\nit("attributes the nested edit", () => {\n'
                    '  expect(defu({ x: { a: 1 } }, { x: { b: 2 } })).toEqual({ x: { a: 1, b: 2 } });\n});\n')
    elif scenario == "source":
        file = directory / source
        original = file.read_text()
        assert original.count("object[key] = _defu(") == original.count("key.toString()") == 1
        file.write_text(original.replace("object[key] = _defu(", "const nestedKey = String(key);\n      object[key] = _defu(")
                        .replace("key.toString()", "nestedKey"))
        return 30
    return 33


for scenario in ["unchanged", "test", "source"]:
    variants = [("package", package), ("direct", direct), ("clean", package)]
    if scenario == "source":
        variants.append(("clean-repeat", package))
    if repeat % 2 == 0:
        variants.reverse()
    answers = {}
    for label, command in variants:
        with tempfile.TemporaryDirectory() as temp:
            project = Path(temp) / "defu"
            shutil.copytree(root, project, symlinks=True)
            if not label.startswith("clean"):
                measured(project, command, f"{scenario}-{label}-seed")
            line = edit(project, scenario)
            answers[label] = measured(project, command, f"{scenario}-{label}", line)
    clean = answers["clean"]
    assert clean["totalTests"] == len(clean["tests"]) == (5 if scenario == "test" else 4)
    assert any(t["name"] == "attributes the nested edit" for t in clean["tests"]) == (scenario == "test")
    if scenario == "source":
        assert "nestedKey" in clean["source"], clean
        for label, answer in answers.items():
            inherited = next(t for t in answer["tests"]
                             if "should ignore inherited enumerable properties" in t["name"])
            assert all(p["test"] != inherited["id"] for p in answer["phases"]), (label, answer)

    differences = {}
    for label in answers:
        different = [k for k in clean.keys() | answers[label].keys() if clean.get(k) != answers[label].get(k)]
        if different:
            differences[label] = different
    if differences:
        raise ValueError(f"{scenario} differs from its clean control: {differences}")
