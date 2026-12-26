#!/usr/bin/env python3
"""Times C and C++ coverage and mutation tools on one project, all on one machine.

usage: bench.py <project> <outdir> [steps]
steps, comma separated: cov, credit, warm, mutants (the prototype's), mull, mull-full
"""

import bisect
import json
import os
import pathlib
import re
import shutil
import sqlite3
import subprocess
import sys
import time

sys.path.insert(0, str(pathlib.Path(__file__).parent))
from projects import PROJECTS  # noqa: E402

LLVM = os.environ.get("LLVM", "22")
GCCV = os.environ.get("GCCV", "15")
JOBS = os.cpu_count()
WORK = pathlib.Path(os.environ["WORK"]).resolve()

GCC = {"CC": f"gcc-{GCCV}", "CXX": f"g++-{GCCV}"}
CLANG = {"CC": f"clang-{LLVM}", "CXX": f"clang++-{LLVM}"}
PROFILE = "-fprofile-instr-generate -fcoverage-mapping"
VARIANTS = {
    "gcc": (GCC, "", None),
    "gcov": (GCC, "--coverage", "gcovr"),
    "gcov-mcdc": (GCC, "--coverage -fcondition-coverage", "gcovr"),
    "clang": (CLANG, "", None),
    "llvm": (CLANG, PROFILE, "llvm-cov"),
    "llvm-mcdc": (CLANG, PROFILE + " -fcoverage-mcdc", "llvm-cov"),
    "supercov": (CLANG, None, None),
    "supercov-gcc": (GCC, None, None),
}
TRIAL = pathlib.Path(__file__).resolve().parent / "trial/target/release/cpp-trial"


def timed(cmd, *, cwd=None, env=None, log=None, check=True):
    """Runs a command, returns its wall and CPU seconds, output to a log."""
    started = time.monotonic()
    with open(log or os.devnull, "ab") as sink:
        sink.write(("$ " + " ".join(map(str, cmd)) + "\n").encode())
        sink.flush()
        child = subprocess.Popen(
            list(map(str, cmd)), cwd=cwd, env={**os.environ, **(env or {})}, stdout=sink, stderr=subprocess.STDOUT
        )
        _, status, usage = os.wait4(child.pid, 0)
        child.returncode = os.waitstatus_to_exitcode(status)
    result = {
        "wall": round(time.monotonic() - started, 3),
        "cpu": round(usage.ru_utime + usage.ru_stime, 3),
        "exit": child.returncode,
    }
    if check and child.returncode != 0:
        tail = pathlib.Path(log).read_text(errors="replace")[-6000:] if log else ""
        raise SystemExit(f"failed ({child.returncode}): {' '.join(map(str, cmd))}\n{tail}")
    return result


def sh(*cmd, cwd=None):
    subprocess.run(list(map(str, cmd)), cwd=cwd, check=True)


def fetch(repo, ref, target):
    if target.exists():
        return
    target.mkdir(parents=True)
    sh("git", "init", "-q", cwd=target)
    sh("git", "remote", "add", "origin", f"https://github.com/{repo}.git", cwd=target)
    sh("git", "fetch", "-q", "--depth", "1", "origin", ref, cwd=target)
    sh("git", "checkout", "-q", "FETCH_HEAD", cwd=target)


def prepare(name, project):
    source = WORK / "src" / name
    fetch(project["repo"], project["commit"], source)
    for path in project.get("submodules", []):
        sh("git", "submodule", "update", "-q", "--init", "--depth", "1", path, cwd=source)
    if "data" in project:
        repo, ref, directory = project["data"]
        fetch(repo, ref, WORK / directory)
    return source


def configure(project, source, build, env, flags, log, extra=()):
    args = [a.format(work=WORK) for a in project["configure"]]
    return timed(
        [
            "cmake", "-G", "Ninja", "-S", source, "-B", build, "-DCMAKE_BUILD_TYPE=Debug",
            f"-DCMAKE_C_FLAGS={flags}", f"-DCMAKE_CXX_FLAGS={flags}", *args, *extra,
        ],
        env=env,
        log=log,
    )


def ctest_args(project):
    args = []
    if "exclude" in project:
        args += ["-E", project["exclude"]]
    if "exclude_labels" in project:
        args += ["-LE", project["exclude_labels"]]
    # Fixtures only set up data that is already here
    return args + ["-FA", ".*"]


def ctests(project, build):
    """The project's tests as ctest runs them: name, command, directory, environment."""
    out = subprocess.run(
        ["ctest", "--test-dir", build, "--show-only=json-v1", *ctest_args(project)],
        check=True, capture_output=True, text=True,
    ).stdout
    tests = []
    for test in json.loads(out)["tests"]:
        properties = {p["name"]: p["value"] for p in test.get("properties", [])}
        if properties.get("DISABLED") or not test.get("command"):
            continue
        environment = dict(e.split("=", 1) for e in properties.get("ENVIRONMENT", []))
        tests.append(
            {
                "name": test["name"],
                "command": test["command"],
                "cwd": properties.get("WORKING_DIRECTORY", str(build)),
                "env": environment,
            }
        )
    return tests


def sizes(build):
    objects = sum(p.stat().st_size for p in build.rglob("*.o"))
    return {"objects_mb": round(objects / 1e6, 1)}


def product_filter(project, source):
    keep = [re.compile("^" + re.escape(str(source)) + "/" + p) for p in project["product"]]
    drop = [re.compile(p) for p in project.get("not_product", [])]
    return lambda path: any(k.search(path) for k in keep) and not any(d.search(path) for d in drop)


def coverage_objects(project, build):
    objects = []
    for test in ctests(project, build):
        exe = pathlib.Path(test["command"][0])
        exe = exe if exe.is_absolute() else pathlib.Path(test["cwd"]) / exe
        if exe.resolve() not in objects:
            objects.append(exe.resolve())
    objects += [p.resolve() for p in build.rglob("*.so") if p.resolve() not in objects]
    return objects


def summarize_llvm(path, is_product):
    data = json.loads(path.read_text())["data"][0]
    total = {}
    for entry in data["files"]:
        if not is_product(entry["filename"]):
            continue
        for metric, value in entry["summary"].items():
            into = total.setdefault(metric, {"count": 0, "covered": 0})
            into["count"] += value["count"]
            into["covered"] += value["covered"]
    return total


def report(kind, project, source, build, out, tag, log):
    is_product = product_filter(project, source)
    if kind == "gcovr":
        target = out / f"{tag}.gcovr.json"
        filters = [a for p in project["product"] for a in ("--filter", re.escape(str(source)) + "/" + p)]
        excludes = [a for p in project.get("not_product", []) for a in ("--exclude", ".*" + p)]
        cost = timed(
            [
                "gcovr", "-r", source, "--gcov-executable", f"gcov-{GCCV}", "-j", JOBS, *filters, *excludes,
                "--merge-mode-functions=separate", "--gcov-ignore-parse-errors=all",
                "--json-summary", out / f"{tag}.gcovr-summary.json", "--json", target, build,
            ],
            cwd=build, log=log, check=False,
        )
        if cost["exit"] == 0:
            summary = json.loads((out / f"{tag}.gcovr-summary.json").read_text())
            cost["summary"] = {k: v for k, v in summary.items() if k != "files"}
        return cost
    profiles = list((build / "prof").glob("*.profraw"))
    merged = build / "cov.profdata"
    merge = timed([f"llvm-profdata-{LLVM}", "merge", "-sparse", *profiles, "-o", merged], log=log)
    first, *rest = coverage_objects(project, build)
    target = out / f"{tag}.llvm.json"
    started = time.monotonic()
    with open(target, "wb") as sink:
        child = subprocess.Popen(
            [f"llvm-cov-{LLVM}", "export", "-format=text", "-skip-functions", "-skip-expansions", "-num-threads", str(JOBS), f"-instr-profile={merged}", str(first)]
            + [a for o in rest for a in ("-object", str(o))],
            stdout=sink,
        )
        _, status, usage = os.wait4(child.pid, 0)
        child.returncode = os.waitstatus_to_exitcode(status)
    cost = {
        "wall": round(merge["wall"] + time.monotonic() - started, 3),
        "cpu": round(merge["cpu"] + usage.ru_utime + usage.ru_stime, 3),
        "exit": child.returncode,
        "profiles": len(profiles),
    }
    if child.returncode == 0:
        cost["summary"] = summarize_llvm(target, is_product)
    return cost


def trial(mode, project, source, compilers, out, tag, log, extra=()):
    """The prototype, one command from the checkout to its report."""
    target = WORK / "trial" / tag
    shutil.rmtree(target, ignore_errors=True)
    command = [TRIAL, mode, "--source", source, "--out", target, "--cc", compilers["CC"], "--cxx", compilers["CXX"], "--jobs", JOBS]
    command += [a for p in project["product"] for a in ("--product", p)]
    command += [a for p in project.get("not_product", []) for a in ("--exclude", p)]
    command += [a for p in ctest_args(project) for a in ("--ctest", p)]
    command += [*extra, "--", *[a.format(work=WORK) for a in project["configure"]]]
    with open(out / f"{tag}.json", "wb") as sink, open(log, "ab") as errors:
        started = time.monotonic()
        child = subprocess.Popen(list(map(str, command)), stdout=sink, stderr=errors)
        _, status, usage = os.wait4(child.pid, 0)
        child.returncode = os.waitstatus_to_exitcode(status)
    row = {"wall": round(time.monotonic() - started, 3), "cpu": round(usage.ru_utime + usage.ru_stime, 3), "exit": child.returncode, **sizes(target)}
    if child.returncode == 0:
        row.update(json.loads((out / f"{tag}.json").read_text()))
    for file in ("coverage.json", "tests.json", "verdicts.json", "state/repairs.log", "state/failed.log", "build.log", "build/ctest.log", "state/dropped.json"):
        if (target / file).exists():
            shutil.copy(target / file, out / f"{tag}-{pathlib.Path(file).name}")
    shutil.rmtree(target, ignore_errors=True)
    print(tag, json.dumps(row), flush=True)
    return row


def coverage(name, project, source, out, rounds, only=None):
    results = {}
    names = [v for v in VARIANTS if not only or v in only]
    for turn in range(rounds):
        order = names[turn % len(names):] + names[: turn % len(names)]
        for variant in order:
            env, flags, kind = VARIANTS[variant]
            if flags is None:
                row = trial("coverage", project, source, env, out, variant, out / f"{variant}-{turn}.log")
                results.setdefault(variant, []).append({"round": turn, **row})
                save(out, name, {"coverage": results})
                continue
            build = WORK / "build" / variant
            shutil.rmtree(build, ignore_errors=True)
            log = out / f"{variant}-{turn}.log"
            row = {"round": turn}
            row["configure"] = configure(project, source, build, env, flags, log)
            row["build"] = timed(["cmake", "--build", build, "-j", JOBS], log=log)
            row.update(sizes(build))
            test_env = {"LLVM_PROFILE_FILE": f"{build}/prof/%p-%m.profraw"} if kind == "llvm-cov" else {}
            row["test"] = timed(
                ["ctest", "--test-dir", build, "-j", JOBS, "--output-junit", out / f"{variant}-{turn}.xml", *ctest_args(project)],
                env=test_env, log=log, check=False,
            )
            junit = (out / f"{variant}-{turn}.xml").read_text(errors="replace")
            row["tests"] = {
                "run": len(re.findall(r'<testcase [^>]*status="run"', junit)),
                "failed": len(re.findall(r'<testcase [^>]*status="fail"', junit)),
            }
            if kind:
                row["report"] = report(kind, project, source, build, out, variant, log)
            results.setdefault(variant, []).append(row)
            print(variant, json.dumps(row), flush=True)
            save(out, name, {"coverage": results})
            shutil.rmtree(build, ignore_errors=True)
    return results


def credit(name, project, source, out, count):
    """The prototype's lines per test against Clang's when it runs that test alone."""
    statements = {f["path"]: f["statements"] for f in json.loads((out / "supercov-coverage.json").read_text())}
    records = json.loads((out / "supercov-tests.json").read_text())
    outside = {(r["program"], r["name"]): r["lines"] for r in records if not r["test"]}
    tests = [r for r in records if r["test"] and r["framework"] in (1, 2, 3)]
    every = max(1, len(tests) // count)
    env, flags, _ = VARIANTS["llvm"]
    build = WORK / "build" / "credit"
    shutil.rmtree(build, ignore_errors=True)
    log = out / "credit.log"
    configure(project, source, build, env, flags, log)
    timed(["cmake", "--build", build, "-j", JOBS], log=log)
    commands = {t["name"]: t for t in ctests(project, build)}
    is_product = product_filter(project, source)
    rows = []
    for record in tests[::every][:count]:
        test = commands[record["program"]]
        exe, *args = test["command"]
        if record["framework"] == 1:
            args = [a for a in args if not a.startswith("--gtest_filter")] + [f"--gtest_filter={record['name']}"]
        elif record["framework"] == 2:
            args += ["".join("\\" + c if c in '\\,[]"*~' else c for c in record["name"])]
        else:
            args += ["--test-case=" + record["name"].replace("\\", "\\\\").replace(",", "\\,")]
        raw = WORK / "one.profraw"
        raw.unlink(missing_ok=True)
        ran = timed([exe, *args], cwd=test["cwd"], env={**test["env"], "LLVM_PROFILE_FILE": str(raw)}, log=log, check=False)
        timed([f"llvm-profdata-{LLVM}", "merge", "-sparse", raw, "-o", WORK / "one.profdata"], log=log)
        path = exe if os.path.isabs(exe) else os.path.join(test["cwd"], exe)
        export = subprocess.run(
            [f"llvm-cov-{LLVM}", "export", "-format=text", "-skip-expansions", f"-instr-profile={WORK / 'one.profdata'}", path]
            + [a for o in build.rglob("*.so") for a in ("-object", str(o))],
            capture_output=True, text=True, check=True,
        ).stdout
        suite = record["name"].split(".")[0] if record["framework"] == 1 else ""
        ours = {}
        for lines in (record["lines"], outside.get((record["program"], ""), {}), outside.get((record["program"], suite), {})):
            for file, numbers in lines.items():
                ours.setdefault(file, set()).update(numbers)
        row = {"program": record["program"], "test": record["name"], "exit": ran["exit"], "same": 0, "only_clang": [], "only_ours": [], "hit": 0}
        for entry in json.loads(export)["data"][0]["files"]:
            file = os.path.relpath(entry["filename"], source)
            if not is_product(entry["filename"]) or file not in statements:
                continue
            keys = [(s[0], s[1]) for s in entry["segments"]]
            counts = {}
            for s in statements[file]:
                i = bisect.bisect_right(keys, (s["line"], s["column"])) - 1
                if i >= 0 and entry["segments"][i][3] and not entry["segments"][i][5]:
                    counts[s["line"]] = max(counts.get(s["line"], 0), entry["segments"][i][2])
            for line, hits in counts.items():
                mine = line in ours.get(file, ())
                row["hit"] += hits > 0
                if (hits > 0) == mine:
                    row["same"] += 1
                else:
                    row["only_clang" if hits > 0 else "only_ours"].append(f"{file}:{line}")
        rows.append(row)
        print("credit", json.dumps({**row, "only_clang": len(row["only_clang"]), "only_ours": len(row["only_ours"])}), flush=True)
    shutil.rmtree(build, ignore_errors=True)
    return rows


def mull_build(project, source, out, profile=PROFILE):
    """Builds with Mull's plugin, coverage on so that it can skip what no test reaches."""
    build = WORK / "build" / ("mull" if profile else "mull-full")
    shutil.rmtree(build, ignore_errors=True)
    config = WORK / "mull.yml"
    lines = ["mutators:", "  - cxx_default", "includePaths:"]
    lines += [f"  - '^{re.escape(str(source))}/{p}'" for p in project["product"]]
    if project.get("not_product"):
        lines += ["excludePaths:"] + [f"  - '{p}'" for p in project["not_product"]]
    config.write_text("\n".join(lines) + "\n")
    log = out / "mull-build.log"
    flags = f"-O0 -fpass-plugin=/usr/lib/mull-ir-frontend-{LLVM} -g -grecord-command-line {profile}"
    env = {**CLANG, "MULL_CONFIG": str(config)}
    row = {
        "configure": configure(project, source, build, env, flags, log, ["-DCMAKE_EXPORT_COMPILE_COMMANDS=ON"]),
        "build": timed(["cmake", "--build", build, "-j", JOBS], env=env, log=log),
        **sizes(build),
        "config": config.read_text(),
        "flags": flags,
    }
    print("mull build", json.dumps(row), flush=True)
    return build, env, row


STATUS = {0: "invalid", 1: "killed", 2: "survived", 3: "timeout", 4: "crashed", 5: "abnormal", 6: "dry", 7: "failfast", 8: "uncovered"}


def mull_run(project, build, env, out, name, *, cache, budget, apart=False):
    """mull-runner once per test program, as its CTest tutorial does, sharing one result cache."""
    reports = WORK / name
    shutil.rmtree(reports, ignore_errors=True)
    reports.mkdir(parents=True)
    rows, started = [], time.monotonic()
    for test in ctests(project, build):
        if time.monotonic() - started > budget:
            rows.append({"test": test["name"], "skipped": "out of budget"})
            continue
        exe, *args = test["command"]
        cmd = ["mull-runner", "--allow-surviving", "--no-output", "--workers", JOBS, "--reporters", "SQLite",
               "--report-dir", reports, "--report-name", test["name"].replace(":", "_").replace("/", "_")]
        cmd += ["--include-not-covered"]
        cmd += ["--cache-path", cache] if cache else ["--no-cache"]
        log = out / f"{name}.log"
        around = {}
        if apart:
            directory = WORK / "apart"
            shutil.rmtree(directory, ignore_errors=True)
            directory.mkdir()
            path = exe if os.path.isabs(exe) else os.path.join(test["cwd"], exe)
            around = {"APART": str(directory), "APART_PROGRAM": path}
            cmd += ["--test-program", pathlib.Path(__file__).resolve().parent / "apart.sh"]
        cost = timed([*cmd, exe, *args], cwd=test["cwd"], env={**env, **test["env"], **around}, log=log, check=False)
        report_file = reports / (test["name"].replace(":", "_").replace("/", "_") + ".sqlite")
        counts = {}
        if report_file.exists():
            with sqlite3.connect(report_file) as db:
                for status, count in db.execute("select execution_status, count(*) from mutant group by 1"):
                    counts[STATUS.get(status, str(status))] = count
        rows.append({"test": test["name"], **cost, "counts": counts})
        print(name, json.dumps(rows[-1]), flush=True)
    return {"wall": round(time.monotonic() - started, 3), "tests": rows}, reports


def mull_verdicts(reports, out, source, into="mull-verdicts.json"):
    """One verdict per mutant: killed by any test program, else timed out, else survived, else uncovered."""
    rank = {"killed": 0, "crashed": 0, "abnormal": 0, "failfast": 0, "timeout": 1, "survived": 2, "uncovered": 3, "dry": 4, "invalid": 5}
    best, programs = {}, {}
    for path in sorted(reports.glob("*.sqlite")):
        with sqlite3.connect(path) as db:
            rows = db.execute(
                "select mutator, directory, filename, line_number, column_number, end_line_number, end_column_number,"
                " mutation_replacement, execution_status, duration, mutant_id from mutant"
            )
            for mutator, _, _, line, column, end_line, end_column, text, status, duration, identifier in rows:
                file = identifier.split(":")[1]
                key = (mutator, os.path.relpath(file, source), line, column, end_line, end_column)
                status = STATUS.get(status, str(status))
                programs.setdefault(key, {})[path.stem] = status
                if key not in best or rank[status] < rank[best[key][0]]:
                    best[key] = (status, path.stem, duration, text)
    rows = [
        {"mutator": k[0], "file": k[1], "line": k[2], "column": k[3], "end_line": k[4], "end_column": k[5],
         "status": v[0], "by": v[1], "ms": v[2], "text": v[3], "programs": programs[k]}
        for k, v in sorted(best.items())
    ]
    counts = {}
    for row in rows:
        counts[row["status"]] = counts.get(row["status"], 0) + 1
    (out / into).write_text(json.dumps(rows))
    return counts


def save(out, name, update):
    path = out / "result.json"
    data = json.loads(path.read_text()) if path.exists() else {"project": name}
    data.update(update)
    path.write_text(json.dumps(data, indent=1))


def main():
    name, out = sys.argv[1], pathlib.Path(sys.argv[2]).resolve()
    steps = (sys.argv[3] if len(sys.argv) > 3 else "cov").split(",")
    options = dict(a.split("=", 1) for a in sys.argv[4:])
    out.mkdir(parents=True, exist_ok=True)
    project = PROJECTS[name]
    source = prepare(name, project)
    save(out, name, {"cpus": JOBS, "commit": project["commit"]})
    if "cov" in steps:
        only = options["variants"].split("+") if "variants" in options else None
        coverage(name, project, source, out, int(options.get("rounds", project["rounds"])), only)
    if "credit" in steps:
        save(out, name, {"credit": credit(name, project, source, out, int(options.get("tests", 20)))})
    budget = float(options.get("budget", 7200))
    apart = "apart" in options
    if "warm" in steps:
        # The first build pays for a cold disk cache: a build that no table shows
        build = WORK / "build" / "warm"
        configure(project, source, build, CLANG, "", out / "warm.log")
        timed(["cmake", "--build", build, "-j", JOBS], log=out / "warm.log")
        shutil.rmtree(build, ignore_errors=True)
    ours, theirs = {}, []
    for turn in range(int(options.get("repeat", 1))):
        suffix = f"-{turn}" if turn else ""
        if "mutants" in steps:
            for compilers in options.get("compilers", "clang").split("+"):
                tag = f"mutants-{compilers}{suffix}"
                ours[tag] = trial("mutants", project, source, GCC if compilers == "gcc" else CLANG, out, tag, out / f"{tag}.log", options.get("trial", "").split())
                save(out, name, {"mutants": ours})
        if "mull" in steps:
            build, env, row = mull_build(project, source, out)
            cache = WORK / "mull-cache.sqlite"
            cache.unlink(missing_ok=True)
            run, reports = mull_run(project, build, env, out, "mull-run", cache=cache, budget=budget, apart=apart)
            run["counts"] = mull_verdicts(reports, out, source, f"mull-verdicts{suffix}.json")
            theirs.append({"build": row, "run": run, "total": round(row["configure"]["wall"] + row["build"]["wall"] + run["wall"], 3)})
            save(out, name, {"mull": theirs})
            shutil.rmtree(build, ignore_errors=True)
    if "mull-full" in steps:
        # Every mutant on every program, each run apart: what Mull finds with nothing in the way
        build, env, row = mull_build(project, source, out, "")
        run, reports = mull_run(project, build, env, out, "mull-full-run", cache=None, budget=budget, apart=True)
        run["counts"] = mull_verdicts(reports, out, source, "mull-full-verdicts.json")
        save(out, name, {"mull_full": {"build": row, "run": run}})
    print((out / "result.json").read_text())


main()
