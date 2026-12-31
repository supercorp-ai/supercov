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
names = ['VaporTests.FileTests/testStreamFileContentHeadersOnlyFirstByte()', 'VaporTests.FileTests/testOpenEndedAndSuffixRangesServeExactBytes()', 'VaporTests.FileTests/testByteRangeServesExactlyTheRequestedBytes()', 'VaporTests.FileTests/testCancelledFileStreamClosesHandle()', 'VaporTests.FileTests/testApplicationFileMiddlewareOptions()', 'VaporTests.FileTests/testPercentDecodedFilePath()', 'VaporTests.FileTests/testApplicationFileMiddlewarePublicDirectory()', 'VaporTests.FileTests/testPercentDecodedRelativePath()', 'VaporTests.FileTests/testDefaultFileRelative()', 'VaporTests.FileTests/testDefaultFileAbsolute()', 'VaporTests.FileTests/testApplicationFileMiddlewareConditionalETag()', 'VaporTests.FileTests/testSimpleETagHeaders()', 'VaporTests.FileTests/testApplicationFileMiddlewareSharedETagCache()', 'VaporTests.FileTests/testStreamFile()', 'VaporTests.FileTests/testAdvancedETagHeaders()', 'VaporTests.FileTests/testRangePastEndOfFileIsClamped()', 'VaporTests.FileTests/testFileMiddlewareOnlyServesGetAndHead()', 'VaporTests.FileETagHashCacheTests/testConfiguredCapacityIsUsed()', 'VaporTests.StreamingBodyTests/testStreamCompletionRunsOnceOnClientDisconnect()', 'VaporTests.HTTPCompressionTests/revalidateFile(advanced:)', 'VaporTests.FileTests/testFileMiddlewareRangePastEndOfFile()', 'VaporTests.FileTests/testStreamFileContentHeaderTail()', 'VaporTests.FileTests/testStreamFileContentHeadersWithin()', 'VaporTests.FileTests/testStreamFileConnectionClose()', 'VaporTests.FileTests/testFileResponseAdvertisesAcceptRanges()', 'VaporTests.FileTests/testStreamFileContentHeaderStart()', 'VaporTests.StreamingBodyTests/testClientAbortMidFileStreamDoesNotBreakServer()', 'VaporTests.FileTests/testAdvancedETagHashIsCached()', 'VaporTests.FileTests/testInvalidRangeHeaderDoesNotCrash()']
path = "Sources/Vapor/Utilities/FileIO.swift"
if "SUPERCOV_BIN" in os.environ:
    binary = os.environ["SUPERCOV_BIN"]
    for i in range(10):
        if run(f"coverage-{i}", [binary, "--", "swift", "test"], timeout=1100) == 0:
            for n in (176, 186, 193, 196):
                cmd = [binary, "runs", "latest", "line", f"{path}:{n}", "--json"]
                query = subprocess.run(cmd, cwd=SRC, text=True, capture_output=True)
                if query.returncode != 0:
                    print(query.stderr, flush=True)
                else:
                    Path(OUT, f"line-{n}-{i}.json").write_text(query.stdout)
    assert len(list(Path(OUT).glob("line-193-*.json"))) >= 5
    sys.exit(0)

cases = [[n for n in names if part in n] for part in ("testClientAbortMid", "testStreamCompletionRunsOnce", "testCancelledFileStream")]
assert all(len(c)==1 for c in cases)
a, d, c = cases
groups = [("all",a+d+c),("abort",a),("disconnect",d),("cancel",c),("ac",a+c),("ad",a+d),("dc",d+c)]
source = Path(SRC, path)
base = source.read_text().splitlines(keepends=True)
assert base[192].strip() == base[175].strip() == 'try await onCompleted(.failure(error))'
for stage, reps in (("clean",3),("remove",5),("trace",20),("restored",3)):
    lines=base.copy()
    if stage=="remove":
        lines[192]="\n"
    if stage=="trace":
        for n in (176,193,196):
            lines[n-1]=lines[n-1].replace('try await onCompleted',f'print("marker-{n}")\n                    try await onCompleted')
    source.write_text("".join(lines))
    assert run("build-"+stage, ["swift","build","--build-tests"])==0
    folder=Path(subprocess.check_output(["swift","build","--show-bin-path"],cwd=SRC,text=True).strip())
    exe=folder/"VaporTests-test-runner"
    assert exe.is_file()
    for i in range(reps):
        for label,selected in (groups if i%2==0 else groups[::-1]):
            if stage=="trace" and len(selected)>1:
                continue
            filters=[arg for name in selected for arg in ("--filter","^"+re.escape(name.split("(")[0])+r"\(")]
            args=[str(exe),"--testing-library","swift-testing"]
            code=run(f"{stage}-{label}-{i}",[*args,*filters],timeout=18 if i==0 else 6)
            if code in (0,1):
                assert ROWS[-1]['testing']==len(selected),(label,code)
assert source.read_text()=="".join(base)
