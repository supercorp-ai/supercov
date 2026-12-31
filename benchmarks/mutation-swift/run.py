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
single = [n for n in names if 'testInvalidRangeHeaderDoesNotCrash' in n]
other = [n for n in names if 'testByteRangeServesExactlyTheRequestedBytes' in n]
assert len(names)==29 and len(single)==len(other)==1
source=Path(SRC)/"Sources/Vapor/Utilities/FileIO.swift"
original=source.read_text().splitlines(keepends=True)
assert original[185].count("offset..<(")==1
for stage in ("clean","changed","restored"):
    lines=original.copy()
    if stage=="changed":
        lines[185]=lines[185].replace("offset..<(","offset...(")
    source.write_text("".join(lines))
    assert run("build-"+stage, ["swift","build","--build-tests"])==0
    folder=Path(subprocess.check_output(["swift","build","--show-bin-path"],cwd=SRC,text=True).strip())
    exe=folder/"VaporTests-test-runner"
    assert exe.is_file()
    groups=[('all',names,False),('serial',names,True),('two',single+other,False),('invalid',single,False),('bytes',other,False)]
    for i in range(16 if stage=="changed" else 8):
        for label,selected,serial in (groups if i%2==0 else groups[::-1]):
            filters=[arg for name in selected for arg in ("--filter","^"+re.escape(name.split("(")[0])+r"\(")]
            args=[str(exe),"--testing-library","swift-testing"]
            if serial:args+=["--no-parallel"]
            code=run(f"{stage}-{label}-{i}",[*args,*filters],timeout=45)
            count=ROWS[-1]['testing']
            if stage!="changed":
                assert code==0 and count==len(selected),(label,count,code)
            elif code in (0,1):
                assert count==len(selected),(label,count,code)
            else:
                assert isinstance(code,int) and code<0,(label,count,code)
