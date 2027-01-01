#!/usr/bin/env python3
"""Mull and Supercov on every mutant of one C or C++ project, taking turns on
one machine, each from a checkout to its last verdict.

    benchmarks/mutation-cpp/compare.py <project> <out-dir> [rounds]

Mull runs as its CTest tutorial has it: its compiler plugin and Clang's
coverage in the build, a configuration file, and `mull-runner` once for each
test program, all of one cache. leveldb's tests write to files of one name, so
its workers each get a directory of their own (apart.sh). Supercov runs as
`supercov mutants -- ctest`, with Clang and with GCC.

Mull's verdicts are those of one more run, which no time counts. As in its
tutorial it takes what one program did with a mutant for what the next would
do, passes over some that the tests reach, and has workers that write to one
file (CLI11's too) fail each other's tests. So there it runs every mutant in
every program, without the cache and the coverage, each worker apart.

Needs Mull with its plugin, Clang, GCC, CMake, Ninja, Catch2 2 and SUPERCOV_BIN.
"""

import collections
import json
import os
import pathlib
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time

LLVM = os.environ.get("LLVM", "22")
GCC = os.environ.get("GCC", "15")
JOBS = str(os.cpu_count())
HERE = pathlib.Path(__file__).resolve().parent
COMPILERS = {"clang": (f"clang-{LLVM}", f"clang++-{LLVM}"), "gcc": (f"gcc-{GCC}", f"g++-{GCC}")}

PROJECTS = {
    "cJSON": {
        "repo": "DaveGamble/cJSON",
        "commit": "c859b25da02955fef659d658b8f324b5cde87be3",
        "configure": ["-DENABLE_CJSON_UTILS=ON", "-DCMAKE_POLICY_VERSION_MINIMUM=3.5"],
        "product": [r"cJSON(_Utils)?\.[ch]$"],
    },
    "CLI11": {
        "repo": "CLIUtils/CLI11",
        "commit": "cbd58a3696887b34c70949aef21a71735a0c2ad5",
        "configure": ["-DCLI11_BUILD_EXAMPLES=OFF", "-DCLI11_BUILD_DOCS=OFF"],
        "product": [r"include/CLI/"],
    },
    "fmt": {
        "repo": "fmtlib/fmt",
        "commit": "208219daff58f2a7438f6931cc2ddc358acf33ef",
        "configure": ["-DFMT_DOC=OFF"],
        "product": [r"include/fmt/", r"src/"],
    },
    "yaml-cpp": {
        "repo": "jbeder/yaml-cpp",
        "commit": "56e3bb550c91fd7005566f19c079cb7a503223cf",
        "configure": ["-DYAML_CPP_BUILD_TOOLS=OFF", "-DYAML_CPP_BUILD_TESTS=ON"],
        "product": [r"src/", r"include/yaml-cpp/"],
    },
    "leveldb": {
        "repo": "google/leveldb",
        "commit": "29465588d3dfdc80fba5e198037582b8fdb5dd60",
        "submodules": ["third_party/googletest"],
        "configure": ["-DLEVELDB_BUILD_BENCHMARKS=OFF"],
        "product": [r"(db|table|util|port|helpers/memenv|include/leveldb)/"],
        "not_product": [r"_test\.(cc|c|h)$", r"testutil\.", r"_test_helper\.h$", r"leveldbutil"],
        "apart": True,
        # Its slowest tests are left out for both tools: with them Mull takes
        # half a day.
        "env": {
            "GTEST_FILTER": "-DBTest.MultiThreaded:AutoCompactTest.*:DBTest.Randomized:Harness.Randomized*:"
            "DBTest.GetEncountersEmptyLevel:DBTest.SparseMerge:DBTest.L0_CompactionBug*:DBTest.NonWritableFileSystem:"
            "DBTest.RepeatedWritesToSameKey:DBTest.ApproximateSizes*:DBTest.HiddenValuesAreRemoved:"
            "DBTest.Fflush_Issue474:SkipTest.Concurrent*"
        },
    },
}

# Mull's `execution_status`, as what the tests did.
STATUS = {1: "detected", 2: "survived", 3: "detected", 4: "detected", 5: "detected", 7: "detected", 8: "not reached"}
OURS = {"killed": "detected", "timeout": "detected", "survived": "survived", "no-coverage": "not reached"}
NAMES = {
    "==": "eq", "!=": "ne", "<": "lt", "<=": "le", ">": "gt", ">=": "ge",
    "+": "add", "-": "sub", "*": "mul", "/": "div", "%": "rem",
}


def timed(command, log, *, cwd=None, env=None, may_fail=False):
    started = time.monotonic()
    with open(log, "ab") as sink:
        sink.write(("$ " + " ".join(map(str, command)) + "\n").encode())
        sink.flush()
        code = subprocess.run(
            list(map(str, command)), cwd=cwd, env={**os.environ, **(env or {})}, stdout=sink, stderr=subprocess.STDOUT
        ).returncode
    if code and not may_fail:
        raise SystemExit(f"{command[0]} failed ({code}), see {log}\n{log.read_text(errors='replace')[-4000:]}")
    return time.monotonic() - started


def configured(project, source, build, compiler, flags="", extra=()):
    cc, cxx = COMPILERS[compiler]
    return [
        "cmake", "-G", "Ninja", "-S", source, "-B", build, "-DCMAKE_BUILD_TYPE=Debug",
        f"-DCMAKE_C_COMPILER={cc}", f"-DCMAKE_CXX_COMPILER={cxx}",
        f"-DCMAKE_C_FLAGS={flags}", f"-DCMAKE_CXX_FLAGS={flags}", *project["configure"], *extra,
    ]


def programs(build):
    said = subprocess.run(
        ["ctest", "--test-dir", build, "--show-only=json-v1"], check=True, capture_output=True, text=True
    ).stdout
    for test in json.loads(said)["tests"]:
        values = {each["name"]: each["value"] for each in test.get("properties", [])}
        if test.get("command") and not values.get("DISABLED"):
            given = dict(each.split("=", 1) for each in values.get("ENVIRONMENT", []))
            yield test["name"], test["command"], values.get("WORKING_DIRECTORY", str(build)), given


def mull(project, source, work, log, whole=False):
    """Seconds, and a verdict for each place and mutator: every program's if `whole`."""
    build = work / "mull"
    shutil.rmtree(build, ignore_errors=True)
    settings = work / "mull.yml"
    lines = ["mutators:", "  - cxx_default", "includePaths:"]
    lines += [f"  - '^{re.escape(str(source))}/{path}'" for path in project["product"]]
    if "not_product" in project:
        lines += ["excludePaths:", *(f"  - '{path}'" for path in project["not_product"])]
    settings.write_text("\n".join(lines) + "\n")
    plugin = f"-O0 -fpass-plugin=/usr/lib/mull-ir-frontend-{LLVM} -g -grecord-command-line"
    flags = plugin if whole else f"{plugin} -fprofile-instr-generate -fcoverage-mapping"
    env = {"MULL_CONFIG": str(settings)}
    command = configured(project, source, build, "clang", flags, ["-DCMAKE_EXPORT_COMPILE_COMMANDS=ON"])
    seconds = timed(command, log, env=env)
    seconds += timed(["cmake", "--build", build, "-j", JOBS], log, env=env)
    reports = work / "reports"
    shutil.rmtree(reports, ignore_errors=True)
    reports.mkdir()
    cache = work / "mull.sqlite"
    cache.unlink(missing_ok=True)
    tests = list(programs(build))
    for index, (_, (program, *arguments), directory, given) in enumerate(tests):
        runner = [
            "mull-runner", "--allow-surviving", "--no-output", "--include-not-covered", "--workers", JOBS,
            "--reporters", "SQLite", "--report-dir", reports, "--report-name", str(index),
            *(["--no-cache"] if whole else ["--cache-path", cache]),
            # Without this a program that takes 3 s is left out.
            "--timeout", "120000",
        ]
        around = {}
        if whole or project.get("apart"):
            apart = work / "apart"
            shutil.rmtree(apart, ignore_errors=True)
            apart.mkdir()
            around = {"APART": str(apart), "APART_PROGRAM": os.path.join(directory, program)}
            runner += ["--test-program", HERE / "apart.sh"]
        given = {**env, **given, **around}
        seconds += timed([*runner, program, *arguments], log, cwd=directory, env=given, may_fail=True)
    found = mull_verdicts(source, reports, len(tests))
    shutil.rmtree(build)
    return seconds, found


def mull_verdicts(source, reports, count):
    # A missing program could turn a detected mutant into a survivor.
    expected = {f"{i}.sqlite" for i in range(count)}
    actual = {p.name for p in reports.glob("*.sqlite")}
    if not expected or actual != expected:
        raise ValueError(f"expected {count} Mull reports, mismatched files: {sorted(expected ^ actual)}")
    order = ["detected", "survived", "not reached"]
    found = {}
    for report in reports.glob("*.sqlite"):
        with sqlite3.connect(report) as rows:
            asked = "select mutator, line_number, column_number, execution_status, mutant_id from mutant"
            for mutator, line, column, status, identifier in rows.execute(asked):
                if status not in STATUS:
                    raise ValueError(f"unknown execution status {status} in {report.name} for {identifier}")
                file = os.path.relpath(identifier.split(":")[1], source)
                place = (file, line, column, mutator)
                found[place] = min(found.get(place, "not reached"), STATUS[status], key=order.index)
    if not found:
        raise ValueError("Mull reported no mutants")
    return found


def place(mutant, lines):
    """Where Mull has the same mutant, and what it calls it."""
    (line, start), (last, end) = mutant["span"]["start"], mutant["span"]["end"]
    # Both compilers report byte columns, even after a UTF-8 comment or
    # literal. Indexing decoded text can turn a prefix ++ into a postfix --.
    old = lines[line - 1][start - 1 : end - 1].decode(errors="replace") if line == last else ""
    new = mutant["id"].rsplit(":", 1)[1]
    kind = mutant["mutator"]
    name = f"{kind} {old} {new}"
    if kind in ("EqualityOperator", "ArithmeticOperator"):
        name = f"cxx_{NAMES[old]}_to_{NAMES[new]}"
    elif kind == "UpdateOperator":
        original, replacement = mutant["original"], mutant["replacement"]
        if (old, new) not in (("++", "--"), ("--", "++")):
            raise ValueError(f"unknown update at {mutant['id']}")
        if original.startswith(old) and replacement == new + original[2:]:
            side = "pre"
        elif original.endswith(old) and replacement == original[:-2] + new:
            side = "post"
        else:
            raise ValueError(f"inconsistent update at {mutant['id']}")
        name = f"cxx_{side}_{'inc' if old == '++' else 'dec'}_to_{side}_{'inc' if new == '++' else 'dec'}"
    return mutant["file"], line, start, name


def supercov(project, source, compiler, log):
    binary = os.environ["SUPERCOV_BIN"]
    build = source / "build"
    for old in (build, source / ".supercov"):
        shutil.rmtree(old, ignore_errors=True)
    seconds = timed(configured(project, ".", "build", compiler), log, cwd=source)
    command = [binary, "mutants", "--", "ctest", "--test-dir", "build", "-j", JOBS]
    seconds += timed(command, log, cwd=source)
    mutants = []
    while True:
        asked = [binary, "runs", "latest", "mutants", "--json", "--limit", "0", "--offset", str(len(mutants))]
        page = json.loads(subprocess.run(asked, cwd=source, check=True, capture_output=True, text=True).stdout)["data"]
        mutants += page["mutants"]
        if not page["mutants"] or len(mutants) >= page["summary"]["mutants"]:
            break
    if not mutants or len(mutants) != page["summary"]["mutants"]:
        raise ValueError(f"incomplete Supercov mutant list ({len(mutants)} rows)")
    texts, found = {}, {}
    for mutant in mutants:
        file = mutant["file"]
        if file not in texts:
            texts[file] = (source / file).read_bytes().split(b"\n")
        status = (mutant.get("strong") or {}).get("status")
        key = place(mutant, texts[file])
        if key in found:
            raise ValueError(f"ambiguous Supercov mutant at {key}")
        found[key] = status
    return seconds, found


def write_verdicts(path, found):
    with path.open("w") as file:
        for key, verdict in sorted(found.items()):
            print(json.dumps([*key, verdict]), file=file)


def reconcile(rounds):
    # A changed result or a mutant missing from any repeat is not an
    # agreement, even if the first round happened to match the other tool.
    keys = set().union(*rounds)
    result = {}
    for key in keys:
        observations = {run.get(key, "missing") for run in rounds}
        if len(observations) > 1:
            result[key] = "varies"
        else:
            result[key] = OURS.get(observations.pop(), "undecided")
    return result


def main():
    name, out = sys.argv[1], pathlib.Path(sys.argv[2]).resolve()
    rounds = int(sys.argv[3]) if len(sys.argv) > 3 else 1
    project = PROJECTS[name]
    out.mkdir(parents=True, exist_ok=True)
    os.environ.update(project.get("env", {}))
    work = pathlib.Path(tempfile.mkdtemp()).resolve()
    source = work / name
    source.mkdir()
    for command in (
        ["init", "-q"],
        ["fetch", "-q", "--depth", "1", f"https://github.com/{project['repo']}", project["commit"]],
        ["checkout", "-q", "FETCH_HEAD"],
        *(["submodule", "update", "-q", "--init", "--depth", "1", path] for path in project.get("submodules", [])),
    ):
        subprocess.run(["git", *command], cwd=source, check=True)
    # Nobody's time holds the first read of the compilers from the disk.
    for compiler in COMPILERS:
        timed(configured(project, source, work / "warm", compiler), out / "warm.log")
        timed(["cmake", "--build", work / "warm", "-j", JOBS], out / "warm.log")
        shutil.rmtree(work / "warm")
    tools = {
        "mull": lambda log: mull(project, source, work, log),
        "clang": lambda log: supercov(project, source, "clang", log),
        "gcc": lambda log: supercov(project, source, "gcc", log),
    }
    times, runs = collections.defaultdict(list), collections.defaultdict(list)
    for turn in range(rounds):
        order = list(tools)
        for tool in order[turn % 3 :] + order[: turn % 3]:
            seconds, found = tools[tool](out / f"{tool}-{turn}.log")
            times[tool].append(round(seconds, 1))
            write_verdicts(out / f"{tool}-{turn}.jsonl", found)
            runs[tool].append(found)
            print(name, tool, times[tool][-1], len(found), flush=True)
    seconds, theirs = mull(project, source, work, out / "mull-whole.log", whole=True)
    print(name, "mull, every mutant in every program", round(seconds, 1), len(theirs), flush=True)
    write_verdicts(out / "mull-whole.jsonl", theirs)
    verdicts = {compiler: reconcile(runs[compiler]) for compiler in COMPILERS}
    verdicts["mull"] = theirs
    summary = {"project": name, "commit": project["commit"][:7], "seconds": times}
    summary["mutants"] = {tool: len(found) for tool, found in verdicts.items()}
    for compiler in COMPILERS:
        ours = verdicts[compiler]
        summary[f"varies across repeats, {compiler}"] = sum(v == "varies" for v in ours.values())
        table, differ = collections.Counter(), []
        for at, verdict in sorted(theirs.items()):
            # Without coverage Mull does not know what no test reaches.
            other = ours.get(at, "not listed").replace("not reached", "survived")
            table[verdict if other == verdict else f"{verdict} / {other}"] += 1
            if other != verdict:
                differ.append(f"{at[0]}:{at[1]}:{at[2]} {at[3]}: Mull {verdict}, Supercov {other}")
        summary[f"mull / supercov, {compiler}"] = dict(table.most_common())
        (out / f"differ-{compiler}.txt").write_text("\n".join(differ) + "\n")
    (out / "summary.json").write_text(json.dumps(summary, indent=1) + "\n")
    print(json.dumps(summary, indent=1))
    shutil.rmtree(work)


if __name__ == "__main__":
    main()
