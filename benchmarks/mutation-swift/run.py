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
names=['DequeTests.RangeReplaceableCollectionTests/test_singleElement', 'DequeTests.DequeTests/test_CollectionConformance']
assert len(names)==2
path=os.path.join(SRC,"Sources/DequeModule/Deque/Deque+Collection.swift")
orig=open(path).readlines()
assert orig[224].strip()=="return i + 1"
for stage in ("clean","changed","restored"):
    source=orig.copy()
    if stage=="changed":
        source[224]=source[224].replace("i + 1","i - 1")
    with open(path,"w") as w:
        w.writelines(source)
    if run("build-"+stage, ["swift","build","--build-tests"]):
        raise SystemExit(1)
    folder = subprocess.check_output(["swift", "build", "--show-bin-path"], cwd=SRC, text=True).strip()
    program = os.path.join(folder, "DequeTests-test-runner")
    assert os.access(program,os.X_OK), (program, os.listdir(folder))
    exe = [program, "--testing-library", "xctest"]
    for i,group in enumerate([names,names[::-1],[names[0]],[names[1]]]):
        for n in range((5 if i==2 else 3) if stage=="changed" else (5 if i==2 else 1)):
            code=run(f"direct-{stage}-{i}-{n}",[*exe,",".join(group)],timeout=14)
            if stage!="changed":
                assert code==0 and ROWS[-1]["xctest"]==len(group)
