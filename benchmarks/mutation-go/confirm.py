"""Recheck surviving Go boundary changes in the original code without switches."""
from pathlib import Path
import collections, json, re, subprocess, sys, time
source, pairs, out = map(Path, sys.argv[1:])
out.mkdir(parents=True, exist_ok=True)
answers = collections.defaultdict(list)
for verdicts in sorted((pairs / "rounds").glob("*/supercov.json")):
    summary = json.loads(verdicts.with_name("summary.json").read_text())["data"]
    data = json.loads(verdicts.read_text())
    assert data["run"] == summary["run"] and summary["testExitCode"] == 0
    for key, result in data["mutants"].items():
        if ":EqualityOperator:" in key and key[-1] in "<>=":
            answers[key].append(result)
assert answers and all(len(r) == 3 for r in answers.values())
def run(name, flags):
    start = time.monotonic()
    p = subprocess.run(["go","test","-count=1","-vet=off",*flags,"./..."],cwd=source,
                       stdout=subprocess.PIPE, stderr=subprocess.STDOUT,timeout=90)
    t = round(time.monotonic()-start,4)
    (out / (name+".log")).write_bytes(p.stdout)
    failed = re.findall(r"^--- FAIL: (\S+)",p.stdout.decode(errors="replace"),re.M)
    if p.returncode and not failed:
        raise RuntimeError(f"{name} did not finish testing")
    return [t, len(failed), failed[:2]]
assert run("prepare",[])[1] == 0
control = run("control",[])
assert control[1] == 0
print("unmodified",source.name,control,flush=True)
rows = []
for key, results in sorted(answers.items()):
    if not any(r["status"]=="survived" and r["tests"]>0 for r in results):
        continue
    match = re.fullmatch(r"(.+):(\d+):(\d+)-(\d+):(\d+):EqualityOperator:(<=?|>=?)",key)
    if not match:
        continue
    file, line, col, end, stop, into = match.groups()
    path = source / file
    lines = path.read_bytes().splitlines(keepends=True)
    assert line == end
    n,a,b = int(line)-1,int(col)-1,int(stop)-1
    old = lines[n][a:b].decode()
    if old.rstrip("=") != into.rstrip("="):
        continue
    assert {old,into} in ({"<","<="},{">",">="})
    lines[n] = lines[n][:a] + into.encode() + lines[n][b:]
    fold = out / str(len(rows))
    fold.mkdir()
    replacement = fold / "edited.go"
    replacement.write_bytes(b"".join(lines))
    overlay = fold / "overlay.json"
    overlay.write_text(json.dumps({"Replace": {str(path): str(replacement)}}))
    attempts = [run(f"{len(rows)}-{i}",["-overlay",str(overlay)]) for i in range(3)]
    result={"id":key,"switches":[r["status"] for r in results],"plain":attempts}
    rows.append(result)
    print(result,flush=True)
(out / "confirmed.json").write_text(json.dumps({"control":control,"edits":rows},indent=1))
