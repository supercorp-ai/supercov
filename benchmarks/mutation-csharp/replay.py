import os, json, subprocess
from pathlib import Path
from verdicts import edited, stryker_rows, joined, verdicts

runner = Path(os.environ["RUNNER_TEMP"])
report = json.loads(next((runner / "first").rglob("mutation-report.json")).read_text())
ours = verdicts((runner / "first/supercov-first.jsonl").read_bytes())
at = runner / "eshop"
out = runner / "out"
out.mkdir(exist_ok=True)
file = "src/Web/Areas/Identity/Pages/Account/ConfirmEmail.cshtml.cs"
entry = next(v for k, v in report["files"].items() if k.endswith("/" + file))
rows = list(stryker_rows(file, entry, False))
path = at / file
source = path.read_bytes()
assert source.decode("utf-8-sig").replace("\r\n", "\n") == entry["source"].lstrip("\ufeff").replace("\r\n", "\n")
command = ["dotnet", "test", "--project", "tests/FunctionalTests/FunctionalTests.csproj", "-f", "net11.0"]
changes = list(joined(ours.items(), rows))
assert len(changes) == 13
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
        try:
            path.write_bytes(edited(source, place, replacement))
            run(f"edit-{n}-{turn}")
        finally:
            path.write_bytes(source)
    run(f"original-{turn}", True)
(out / "changes.json").write_text(json.dumps(changes))
