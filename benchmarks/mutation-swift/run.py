#!/usr/bin/env python3
"""One package of the Swift benchmark: Swift's usual tools and Supercov, one machine, in turns.

usage: run.py <package> <out> [coverage] [mutants]

`coverage` times `swift test` as it is, with the compiler's own coverage and
under Supercov, each from nothing, again, and after an edit, and compares the
lines that llvm-cov and Supercov report.

`mutants` times Muter and Supercov on the same files, each from nothing, joins
their mutants by place and operator, and writes every one they disagree on into
the package by hand to see what `swift test` says of it.

Needs SUPERCOV_BIN and MUTER, and Swift, git and Python. ROUNDS is how often
each is timed (default 3), WORK where the packages go.
"""
import glob, json, os, re, shutil, signal, statistics, subprocess, sys, time

from verdicts import Source, compare_round, original, repeated, snapshot, test_totals, verify_coverage, verify_tests

HERE = os.path.dirname(os.path.abspath(__file__))
NAME, OUT, LEGS = sys.argv[1], os.path.abspath(sys.argv[2]), sys.argv[3:] or ["coverage", "mutants"]
SPEC = json.load(open(os.path.join(HERE, "projects.json")))[NAME]
WORK = os.path.abspath(os.environ.get("WORK", "work"))
SRC = os.path.join(WORK, NAME)
ROUNDS = int(os.environ.get("ROUNDS", "3"))
TRIES = 4
TESTS = SPEC.get("tests", [])
ROWS = []
SUMMARY = {"project": NAME, "commit": SPEC["commit"]}


def run(label, cmd, cwd=SRC, env=None, timeout=None):
    """Runs `cmd`, its output in `<label>.log`, and records how long it took."""
    start = time.monotonic()
    log = os.path.join(OUT, label + ".log")
    with open(log, "wb") as out:
        process = subprocess.Popen(cmd, cwd=cwd, env={**os.environ, **(env or {})}, stdout=out, stderr=subprocess.STDOUT, start_new_session=True)
        try:
            code = process.wait(timeout)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()
            code = "timeout"
    row = {"label": label, "seconds": round(time.monotonic() - start, 2), "code": code}
    text = said(label)
    row.update(test_totals(text))
    ROWS.append(row)
    json.dump(ROWS, open(os.path.join(OUT, "rows.json"), "w"), indent=1)
    print(json.dumps(row), flush=True)
    if code != 0:
        print("".join("    " + line + "\n" for line in text.splitlines()[-25:]), flush=True)
    return code


def said(label):
    return re.sub(r"\x1b\[[0-9;]*m", "", open(os.path.join(OUT, label + ".log"), errors="replace").read())


os.makedirs(OUT, exist_ok=True)
os.makedirs(SRC, exist_ok=True)
for words in (["init", "-q"], ["remote", "add", "origin", f"https://github.com/{SPEC['repo']}.git"], ["fetch", "-q", "--depth", "1", "origin", SPEC["commit"]], ["checkout", "-q", "FETCH_HEAD"]):
    subprocess.run(["git", *words], cwd=SRC, check=True)
open(os.path.join(SRC, ".git/info/exclude"), "a").write(".build-*\n.supercov\n")
from pathlib import Path
src = Path(SRC) / "Sources/DequeModule"
single = "DequeTests.RangeReplaceableCollectionTests/test_singleElement"
growth = "DequeTests.DequeAllocationTests/test_singleInsertions_growExponentially"
sequence = "DequeTests.RangeReplaceableCollectionTests/test_sequenceInitializer"
edits = [
    ("Deque/Deque+Collection.swift",225,"i + 1","i - 1",single),
    ("Deque/Deque._UnsafeHandle.swift",466,"count += 1","count -= 1",growth),
    ("_UnsafeDequeSegments.swift",212,"var wrapped = false","var wrapped = true",sequence),
    ("_UnsafeDequeSegments.swift",224,"unsafe first.count + copied : copied","copied : unsafe first.count + copied",sequence),
]
original = {f:(src/f).read_text() for f,*_ in edits}
for i,stage in enumerate(["clean","index","growth","flag","swap","restored"]):
    files=original.copy()
    cases=[single,growth,sequence]
    if 1 <= i <= 4:
        name,line,before,after,case=edits[i-1]
        cases=[case]
        text=files[name].splitlines(keepends=True)
        assert text[line-1].count(before)==1
        text[line-1]=text[line-1].replace(before,after)
        files[name]="".join(text)
    for name,value in files.items():
        if (src/name).read_text()!=value:
            (src/name).write_text(value)
    if run("build-"+stage, ["swift","build","--build-tests"]):
        raise SystemExit(1)
    folder=Path(subprocess.check_output(["swift","build","--show-bin-path"],cwd=SRC,text=True).strip())
    test=folder/"DequeTests-test-runner"
    if test.is_file():
        command=[str(test),"--testing-library","xctest"]
    else:
        [program]=[p for p in folder.glob("*.xctest") if os.access(p,os.X_OK)]
        command=[str(program),"--testing-library","xctest"]
    for case in cases:
        for repeat in range(5):
            label=f"{stage}-{case.split('/')[-1]}-{repeat}"
            code=run(label,[*command,case],timeout=13)
            assert case.split("/")[-1] in said(label)
            if stage in ("clean","restored"):
                assert code==0 and ROWS[-1]["xctest"]==1
for row in ROWS:
    if row["label"].startswith(("index-","growth-","flag-","swap-")):
        assert row["code"] not in (0,"timeout")
