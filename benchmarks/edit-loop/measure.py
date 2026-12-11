"""Time full-suite reruns through the first query of the edited line."""
import json
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

fixture, scenario, root_arg, output_arg = sys.argv[1:]
root = Path(root_arg).resolve()
out = Path(output_arg).resolve()
out.mkdir(parents=True)
if fixture == "excalidraw":
    command = ["./node_modules/.bin/vitest", "run"]
    source = root / "packages/math/src/range.ts"
    test = root / "packages/math/tests/range.test.ts"
    token = "return a1 >= b0;"
    changed = "return b0 <= a1;"
    add = '\nit("edit loop comparison", () => { expect(rangesOverlap(rangeInclusive(0, 3), rangeInclusive(1, 2))).toBe(true); });\n'
else:
    command = ["go", "test", "-count=1", "./..."]
    source = root / "version4.go"
    test = root / "uuid_test.go"
    token = "return Must(NewRandom())"
    changed = "return Must(NewRandom()) // edited return"
    add = '\nfunc TestEditLoopComparison(t *testing.T) { if New().Version() != 4 { t.Fatal("wrong version") } }\n'
if scenario == "source":
    assert source.read_text().count(token+"\n") == 1
rows = []
def measure(name):
    place = changed if scenario == "source" and name != "seed" else token
    line = next(i for i,s in enumerate(source.read_text().splitlines(),1) if place in s)
    start = time.monotonic()
    with (out / f"{name}.log").open("w") as log:
        proc = subprocess.run(["supercov","--",*command],cwd=root,stdout=log,stderr=subprocess.STDOUT)
    end_run = time.monotonic()
    result = subprocess.run(["supercov","runs","latest","line",f"{source.relative_to(root)}:{line}","--limit","0","--json"],cwd=root,capture_output=True,check=True)
    end = time.monotonic()
    data = json.loads(result.stdout)["data"]
    assert data["covered"] and data["totalTests"] == len(data["tests"]) > 0
    run = data.pop("run")
    if "assess" in data.get("assertions",{}):
        data["assertions"]["assess"] = data["assertions"]["assess"].replace(run,"<run>")
    (out / f"{name}.json").write_text(json.dumps(data,indent=2))
    text = (out / f"{name}.log").read_text(errors="replace")
    rows.append(dict(name=name, exit=proc.returncode, total=end-start, query=end-end_run,
                     phases=dict(re.findall(r"(\w+)=([\d.]+)ms",text))))
    (out/"timings.json").write_text(json.dumps(rows,indent=2))
    if proc.returncode:
        raise RuntimeError(f"{name}: suite exited {proc.returncode}; see uploaded log")
    return data

measure("seed")
if scenario == "source":
    source.write_text(source.read_text().replace(token+"\n",changed+"\n"))
elif scenario == "test":
    with test.open("a") as f: f.write(add)
warm = measure("warm")
# The job owns this disposable clone. Retain the package and compiler caches
# while starting the control with empty Supercov history and workspace.
store = root / ".supercov"
assert root.parent == Path(__import__("os").environ["RUNNER_TEMP"]).resolve()
assert store.is_dir() and not store.is_symlink()
shutil.rmtree(store)
clean = measure("clean")
different = [k for k in clean.keys() | warm.keys() if clean.get(k) != warm.get(k)]
if different: raise ValueError(f"line answers differ in {different}")
