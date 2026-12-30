import os, json, subprocess
from pathlib import Path
from verdicts import edited, stryker_rows, joined, verdicts, FOUND, NOT_FOUND

runner = Path(os.environ["RUNNER_TEMP"])
report = json.loads(next((runner / "first").rglob("mutation-report.json")).read_text())
ours = verdicts(b"\n".join(line for line in (runner / "verdicts/1/all.jsonl").read_bytes().splitlines() if json.loads(line).get("strong")))
at = runner / "eshop"
out = runner / "out"
out.mkdir(exist_ok=True)
rows = []
for name, entry in report["files"].items():
    rows.extend(stryker_rows(name.split("/stryker/")[-1], entry, False))
command = ["dotnet", "test", "--project", "tests/FunctionalTests/FunctionalTests.csproj", "-f", "net11.0"]
changes = [x for x in joined(ours.items(), rows) if {x[2], x[3][2]} <= FOUND | NOT_FOUND and (x[2] in FOUND) != (x[3][2] in FOUND)]
assert len(changes) == 5
def run(key, original=False):
    with (out / (key + ".log")).open("wb") as stream:
        result = subprocess.run(command, cwd=at, stdout=stream, stderr=subprocess.STDOUT, timeout=150)
    print(key, result.returncode)
    if original:
        result.check_returncode()

run("original-start", True)
for turn in range(2):
    for n, ((place, kind), new, status, (mutator, replacement, reported)) in enumerate(changes):
        print(n, place, kind, new, status, reported)
        path = at / place[0]
        source = path.read_bytes()
        entry = next(v for k, v in report["files"].items() if k.endswith("/" + place[0]))
        assert source.decode("utf-8-sig").replace("\r\n", "\n") == entry["source"].lstrip("\ufeff").replace("\r\n", "\n")
        try:
            path.write_bytes(edited(source, place, replacement))
            run(f"edit-{n}-{turn}")
        finally:
            path.write_bytes(source)
    run(f"original-{turn}", True)
(out / "changes.json").write_text(json.dumps(changes))
