import json, os, subprocess
from pathlib import Path
from verdicts import edited

runner = Path(os.environ["RUNNER_TEMP"])
at = runner / "eshop"
out = runner / "out"
out.mkdir(exist_ok=True)
ids = [
    "src/Infrastructure/Data/CatalogContextSeed.cs:89:55-89:82:StringLiteral:empty",
    "src/Infrastructure/Data/CatalogContextSeed.cs:90:52-90:76:StringLiteral:empty",
    "src/Infrastructure/Data/CatalogContextSeed.cs:90:85-90:142:StringLiteral:empty",
    "src/Web/Pages/Manage/MyAccount.cshtml.cs:67:17-67:42:BooleanLiteral:removed",
    "src/Web/Program.cs:69:30-69:34:BooleanLiteral:false"
]
edits = {row["id"]: row for row in map(json.loads, (runner / "verdicts/1/all.jsonl").open()) if row["id"] in ids}
assert set(edits) == set(ids)
command = ["dotnet", "test", "--project", "tests/FunctionalTests/FunctionalTests.csproj", "-f", "net11.0"]
def run(key, original=False):
    with (out / (key + ".log")).open("wb") as stream:
        result = subprocess.run(command, cwd=at, stdout=stream, stderr=subprocess.STDOUT, timeout=150)
    print(key, result.returncode)
    if original:
        result.check_returncode()

(out / "changes.json").write_text(json.dumps(list(edits[id] for id in ids)))
run("original-start", True)
for turn in range(3):
    for n, id in enumerate(ids):
        row = edits[id]
        place = (row["file"], *row["span"]["start"], *row["span"]["end"])
        path = at / place[0]
        source = path.read_bytes()
        assert edited(source, place, row["original"]) == source
        try:
            path.write_bytes(edited(source, place, row["replacement"]))
            run(f"edit-{n}-{turn}")
        finally:
            path.write_bytes(source)
    run(f"original-{turn}", True)
