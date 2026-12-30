"""Replay the seven detections peculiar to Supercov in the Clang comparison.
Apply each change alone in a throwaway checkout and run plain CTest.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from compare import PROJECTS, configured, JOBS

cases = [
    ("db/version_set.cc", 1227, 33, "==", "!="),
    ("db/version_set.cc", 1504, 30, "==", "!="),
    ("db/dbformat.h", 174, 9, "<", "<="),
    ("include/leveldb/status.h", 63, 45, "==", "!="),
    ("util/coding.h", 112, 24, "==", "!="),
    ("util/random.h", 35, 30, "*", "/"),
    ("util/random.h", 49, 43, "%", "/"),
]

def run(source, build, output, cases, repeats, jobs):
    project = PROJECTS["leveldb"]
    output.mkdir(exist_ok=True)
    records = []
    def test(name, count):
        for i in range(count):
            log = output / f"{name}-{i}.log"
            with tempfile.TemporaryDirectory() as work, log.open("wb") as file:
                result = subprocess.run(
                    ["ctest", "--test-dir", build, "--timeout", "45", "-j", jobs, "-V", "--no-tests=error"],
                    stdout=file, stderr=subprocess.STDOUT,
                    env={**os.environ, **project["env"], "TEST_TMPDIR": work})
            text = log.read_text(errors="replace")
            result_row = {"case": name, "round": i, "returncode": result.returncode,
                          "results": [line.strip() for line in text.splitlines() if "Test #" in line]}
            assert len(result_row["results"]) == 3, result_row
            print(result_row, flush=True)
            records.append(result_row)
            (output / "runs.json").write_text(json.dumps(records, indent=2))
            if name.startswith("baseline"):
                result.check_returncode()
    def compile_project():
        subprocess.run(["cmake", "--build", build, "-j", jobs], check=True)

    compile_project()
    test("baseline-before", 2)
    for name, line, column, old, new in cases:
        path = source / name
        original = path.read_bytes()
        rows = original.decode().splitlines(keepends=True)
        text = rows[line - 1]
        assert text[column-1:].startswith(old)
        rows[line-1] = text[:column-1] + new + text[column-1+len(old):]
        print(name, line, column, text.strip(), "->", rows[line-1].strip(), flush=True)
        try:
            path.write_text("".join(rows))
            compile_project()
            test(f"{path.stem}-{line}", repeats if line in (1227, 1504) else 1)
        finally:
            path.write_bytes(original)
    compile_project()
    test("baseline-after", 1)

if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as root:
        project = PROJECTS["leveldb"]
        source, build = Path(root) / "leveldb", Path(root) / "build"
        source.mkdir()
        for args in (["init", "-q"],
                     ["fetch", "-q", "--depth=1", f"https://github.com/{project['repo']}", project["commit"]],
                     ["checkout", "-q", "FETCH_HEAD"],
                     ["submodule", "update", "-q", "--init", "--depth", "1", *project["submodules"]]):
            subprocess.run(["git", *args], cwd=source, check=True)
        subprocess.run(configured(project, source, build, "clang"), check=True)
        run(source, build, Path(sys.argv[1]), cases, 10, JOBS)
