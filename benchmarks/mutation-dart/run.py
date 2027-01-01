"""One project on one Linux runner. Keep both tools' reports from each pass."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

BLOC = ("felangel/bloc", "57a02264a155b6146deffbce7c0f19a4d8b2bbb5")
PROJECTS = {
    "bloc": (*BLOC, "packages/bloc", "lib/src/bloc.dart"),
    "flutter_bloc": (*BLOC, "packages/flutter_bloc", "lib/src/bloc_builder.dart"),
    "shelf": ("dart-lang/shelf", "ec6c15dcad7bedbde00d6c356bded07608834bd6", "pkgs/shelf", "lib/src/request.dart"),
}
MUTANT = "bcd0234b1a1f21318011e2da87cc589fcf64035f"


def run(project, work, out):
    repository, commit, package, edit = PROJECTS[project]
    # This revision of mutant always invokes flutter test, including on
    # pure Dart packages. Give both tools the same runner.
    test = ["flutter", "test", "--no-pub"]
    binary = os.environ["SUPERCOV_BIN"]
    out.mkdir(parents=True)
    source = work / "source"
    source.mkdir(parents=True)

    def command(root, *args):
        subprocess.run(args, cwd=root, check=True)

    command(source, "git", "init", "-q")
    command(source, "git", "fetch", "-q", "--depth=1", f"https://github.com/{repository}.git", commit)
    command(source, "git", "checkout", "-q", "FETCH_HEAD")
    # Both bloc packages share a workspace with Flutter dependencies.
    command(source / package, "dart" if project == "shelf" else "flutter", "pub", "get")
    command(source, "dart", "pub", "global", "activate", "--source", "git",
            "https://github.com/dmkasperski/mutant", "--git-ref", MUTANT)
    for tool in ["mutant", "supercov"]:
        shutil.copytree(source, work / tool, symlinks=True)

    def measure(tool, stage, args):
        root = work / tool / package
        if stage == "edit":
            with (root / edit).open("a") as file:
                file.write("\n// benchmark edit\n")
        tests = sorted(path.relative_to(root).as_posix() for path in (root / "test").rglob("*_test.dart")
                       if path.is_file())
        label = f"{stage}-{tool}"
        print(label, args, flush=True)
        with (out / f"{label}.log").open("w") as log, (out / f"{label}.stdout").open("w") as stdout:
            start = time.monotonic()
            result = subprocess.run(args, cwd=root, stdout=stdout, stderr=log)
            elapsed = time.monotonic() - start
        row = dict(project=project, commit=commit, stage=stage, tool=tool, file=edit if stage == "edit" else None,
                   seconds=elapsed, exitCode=result.returncode, runner="flutter" if tool == "mutant" else test[0],
                   testFiles=tests)
        if tool == "supercov":
            row["testRoster"] = 1
        with (out / "times.jsonl").open("a") as file:
            print(json.dumps(row), file=file)
        print(row, flush=True)
        result.check_returncode()
        if tool == "supercov":
            run_id = json.loads((out / f"{label}.stdout").read_text())["run"]
            with (out / f"{label}-tests.json").open("w") as tests:
                subprocess.run(["node", Path(__file__).resolve().with_name("tests.mjs"), run_id],
                               cwd=root, stdout=tests, check=True)
            command(root, binary, "runs", run_id, "mutants", "--format", "jsonl",
                    "--output", str(out / f"{label}.jsonl"))

    for stage in ["clean", "edit"]:
        # Supercov mutants includes measurement. Export its detailed verdicts
        # afterwards, before another run can replace the latest run.
        measure("supercov", stage, [binary, "mutants", "--json", *([] if stage == "clean" else ["--file", edit]), "--", *test])
        measure("mutant", stage, ["mutant", "run", *(["--all"] if stage == "clean" else ["--files", edit]),
                                  "--report-dir", str(out / f"{stage}-mutant")])


if __name__ == "__main__":
    run(sys.argv[1], Path(sys.argv[2]).resolve(), Path(sys.argv[3]).resolve())
