#!/usr/bin/env python3
"""The Swift trial's baselines: one package, every tool, one machine.

usage: bench.py <package> <out> <leg>...
"""
import json, os, re, resource, shutil, signal, subprocess, sys, time

HERE = os.path.dirname(os.path.abspath(__file__))
PACKAGES = json.load(open(os.path.join(HERE, "packages.json")))
NAME, OUT, LEGS = sys.argv[1], os.path.abspath(sys.argv[2]), sys.argv[3:]
WORK = os.path.abspath(os.environ.get("WORK", "work"))
SPEC = PACKAGES[NAME]
SRC = os.path.join(WORK, NAME)
ROWS = []
os.makedirs(OUT, exist_ok=True)
os.makedirs(WORK, exist_ok=True)


def run(label, cmd, cwd=None, env=None, timeout=None):
    """Runs `cmd`, its output in `<label>.log`, and records wall and CPU seconds."""
    before, start = resource.getrusage(resource.RUSAGE_CHILDREN), time.monotonic()
    log = os.path.join(OUT, label + ".log")
    with open(log, "wb") as out:
        proc = subprocess.Popen(cmd, cwd=cwd or SRC, env={**os.environ, **(env or {})},
                                stdout=out, stderr=subprocess.STDOUT, start_new_session=True)
        try:
            code = proc.wait(timeout)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait()
            code = "timeout"
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    row = {"label": label, "wall": round(time.monotonic() - start, 2),
           "cpu": round(after.ru_utime + after.ru_stime - before.ru_utime - before.ru_stime, 2), "code": code}
    text = open(log, errors="replace").read()
    for pattern, key in ((r"Executed (\d+) tests?, with (?:\d+ tests? skipped and )?(\d+) failures?", "xctest"),
                         (r"Test run with (\d+) tests?(?: in \d+ suites?)? (passed|failed)", "testing")):
        found = re.findall(pattern, text)
        if found:
            row[key] = list(found[-1])
    ROWS.append(row)
    print(json.dumps(row), flush=True)
    json.dump(ROWS, open(os.path.join(OUT, "rows.json"), "w"), indent=1)
    if code != 0:
        print("".join("    " + line + "\n" for line in text.splitlines()[-25:]), flush=True)
    return code


def edit(tag):
    path = os.path.join(SRC, SPEC["edit"])
    text = open(path).read().split("\n// bench edit\n")[0]
    open(path, "w").write(text + f"\n// bench edit\nfileprivate func __benchEdit() -> Int {{ {tag} }}\n")


def restore():
    subprocess.run(["git", "checkout", "-q", "--", "."], cwd=SRC, check=True)


def clone():
    if os.path.isdir(SRC):
        return
    os.makedirs(SRC)
    for cmd in (["git", "init", "-q"], ["git", "remote", "add", "origin", f"https://github.com/{SPEC['repo']}.git"],
                ["git", "fetch", "-q", "--depth", "1", "origin", SPEC["commit"]], ["git", "checkout", "-q", "FETCH_HEAD"]):
        subprocess.run(cmd, cwd=SRC, check=True)


def plain():
    """`swift build` and `swift test` as a developer runs them."""
    for round_ in range(int(os.environ.get("ROUNDS", "1"))):
        shutil.rmtree(os.path.join(SRC, ".build-plain"), ignore_errors=True)
        s = ["--scratch-path", ".build-plain"]
        run(f"plain-resolve-{round_}", ["swift", "package", *s, "resolve"])
        run(f"plain-build-clean-{round_}", ["swift", "build", "--build-tests", *s])
        for i in range(3):
            run(f"plain-test-{round_}-{i}", ["swift", "test", "--skip-build", *s])
        edit(round_ + 1)
        run(f"plain-build-edit-{round_}", ["swift", "build", "--build-tests", *s])
        restore()


def coverage():
    """The same with the compiler's own coverage, and llvm-cov's report of it."""
    for round_ in range(int(os.environ.get("ROUNDS", "1"))):
        shutil.rmtree(os.path.join(SRC, ".build-cov"), ignore_errors=True)
        s = ["--scratch-path", ".build-cov"]
        c = ["--enable-code-coverage"]
        run(f"cov-resolve-{round_}", ["swift", "package", *s, "resolve"])
        run(f"cov-build-clean-{round_}", ["swift", "build", "--build-tests", *c, *s])
        for i in range(3):
            run(f"cov-test-{round_}-{i}", ["swift", "test", "--skip-build", *c, *s])
        if round_ == 0:
            llvm_cov(s)
        edit(round_ + 1)
        run(f"cov-build-edit-{round_}", ["swift", "build", "--build-tests", *c, *s])
        restore()


def llvm_cov(s):
    """llvm-cov's own lines, from the profile and the test binaries that `swift test` left."""
    base = os.path.realpath(subprocess.check_output(["swift", "build", "--show-bin-path", *s], cwd=SRC).decode().strip())
    objects = []
    for name in sorted(os.listdir(base)):
        path = os.path.join(base, name)
        if os.path.isfile(path) and not name.endswith((".json", ".o", ".a")) and os.path.getsize(path) > 20000:
            data = open(path, "rb").read()
            if data[:4] == b"\x7fELF" and b"__llvm_covmap" in data:
                objects.append(path)
    print("coverage objects", [(os.path.basename(o), os.path.getsize(o)) for o in objects], flush=True)
    data = os.path.join(base, "codecov/default.profdata")
    if not objects or not os.path.exists(data):
        return
    objects = [objects[0]] + [x for f in objects[1:] for x in ("-object", f)]
    ignore = ["-ignore-filename-regex", r"\.build|/Tests/|DerivedSources"]
    run("llvm-cov-lcov", ["sh", "-c", 'llvm-cov export -format=lcov "$@" > ' + os.path.join(OUT, "llvm-cov.lcov"), "x", *objects, "-instr-profile", data, *ignore])
    run("llvm-cov-report", ["llvm-cov", "report", *objects, "-instr-profile", data, *ignore])


SWIFT = ["swift", "build", "--build-tests"]


def trio():
    """Plain, the compiler's coverage and the prototype's, on one machine: clean builds, test runs that take turns, a rebuild after an edit."""
    flags = {"plain": [], "cov": ["--enable-code-coverage"]}
    out = os.path.join(OUT, "sc-coverage")
    copy = os.path.join(WORK, "sc", NAME, "coverage", NAME)
    for round_ in range(int(os.environ.get("ROUNDS", "1"))):
        for name, extra in flags.items():
            s = ["--scratch-path", f".build-{name}"]
            shutil.rmtree(os.path.join(SRC, s[1]), ignore_errors=True)
            run(f"{name}-resolve-{round_}", ["swift", "package", *s, "resolve"])
            run(f"{name}-build-{round_}", [*SWIFT, *extra, *s])
        shutil.rmtree(os.path.join(WORK, "sc", NAME), ignore_errors=True)
        proto("coverage", f"sc-build-{round_}", "--build-only", timeout=5400)
        for i in range(int(os.environ.get("REPEATS", "5"))):
            for name, extra in flags.items():
                run(f"{name}-test-{round_}-{i}", ["swift", "test", "--skip-build", *extra, "--scratch-path", f".build-{name}"])
            hits = os.path.join(out, "again")
            shutil.rmtree(hits, ignore_errors=True)
            os.makedirs(hits)
            run(f"sc-test-{round_}-{i}", ["swift", "test", "--skip-build", "--scratch-path", ".build"], cwd=copy, env={"SUPERCOV_OUT": hits})
            shutil.rmtree(hits)
        if round_ == 0:
            llvm_cov(["--scratch-path", ".build-cov"])
            proto("coverage", "sc-whole", timeout=5400)
            for name in ("supercov.lcov", "summary.json", "tests.json", "outside.json"):
                if os.path.exists(os.path.join(out, name)):
                    shutil.copy(os.path.join(out, name), os.path.join(OUT, "sc-" + name.replace("supercov", "cov")))
            lcov = [os.path.join(OUT, n) for n in ("llvm-cov.lcov", "sc-cov.lcov")]
            if all(os.path.exists(p) for p in lcov):
                run("compare", [sys.executable, os.path.join(HERE, "compare.py"), *lcov, SRC, os.path.join(OUT, "compare.json")])
                show("compare")
            shutil.rmtree(os.path.join(out, "hits"), ignore_errors=True)
        edit(round_ + 1)
        for name, extra in flags.items():
            run(f"{name}-edit-{round_}", [*SWIFT, *extra, "--scratch-path", f".build-{name}"])
        proto("coverage", f"sc-edit-{round_}", "--build-only", timeout=5400)
        restore()


def muter_plan():
    """How many mutants Muter makes of the whole package, and whether its build of them passes."""
    muter = os.environ["MUTER"]
    run("muter-init", [muter, "init"])
    conf = os.path.join(SRC, "muter.conf.yml")
    if os.path.exists(conf):
        shutil.copy(conf, OUT)
        print(open(conf).read(), flush=True)
    run("muter-plan", [muter, "mutate-without-running", "--skip-coverage", "--skip-update-check"], timeout=1800)
    for folder, _, names in os.walk(WORK):
        if ".build" in folder:
            continue
        for name in names:
            if name == "muter-mappings.json":
                shutil.copy(os.path.join(folder, name), OUT)
                print("mapping", os.path.join(folder, name), flush=True)
    mutated = SRC + "_mutated"
    if os.path.isdir(mutated):
        run("muter-plan-build", ["swift", "build", "--build-tests", "--scratch-path", ".build-m"], cwd=mutated, timeout=2400)
        shutil.rmtree(mutated, ignore_errors=True)
    subprocess.run(["git", "clean", "-fdq", "-e", ".build*"], cwd=SRC)


def xcmutate_plan():
    run("xcmutate-plan", [os.environ["XCMUTATE"], "plan", "--package", ".", "--runner", "swiftpm"], timeout=900)


def layout():
    """How SwiftPM lays out and starts the test binaries on Linux."""
    s = ["--scratch-path", ".build-plain"]
    run("layout-build", ["swift", "build", "--build-tests", *s])
    run("layout-test", ["swift", "test", "--skip-build", "-v", *s])
    for line in open(os.path.join(OUT, "layout-test.log"), errors="replace"):
        if "test-runner" in line or ".xctest" in line or "testing-library" in line:
            print("   ", line.strip()[:600])
    subprocess.run("cd \"$(swift build --show-bin-path --scratch-path .build-plain)\" && ls -la | head -60 && for r in *-test-runner *.xctest; do [ -f \"$r\" ] && ./$r --help 2>&1 | head -30 && ./$r --list-tests 2>&1 | head -5; done; true", shell=True, cwd=SRC)


def show(name):
    path = os.path.join(OUT, name + ".log")
    print("".join("  | " + line + "\n" for line in open(path, errors="replace").read().splitlines()[-40:]), flush=True)


def proto(mode, label, *words, timeout=None):
    out = os.path.join(OUT, "sc-" + mode)
    run(label, [sys.executable, os.path.join(HERE, "proto.py"), mode, SRC, out, "--work", os.path.join(WORK, "sc", NAME), *words], cwd=WORK, timeout=timeout)
    show(label)
    return out


def sc_coverage():
    """The prototype's coverage: a clean build, three test runs, a rebuild after one edit."""
    for round_ in range(int(os.environ.get("ROUNDS", "1"))):
        shutil.rmtree(os.path.join(WORK, "sc", NAME), ignore_errors=True)
        out = proto("coverage", f"sc-coverage-clean-{round_}", timeout=5400)
        if round_ == 0:
            for name in ("supercov.lcov", "summary.json", "tests.json"):
                if os.path.exists(os.path.join(out, name)):
                    shutil.copy(os.path.join(out, name), os.path.join(OUT, "sc-" + name.replace("supercov", "cov")))
        copy = os.path.join(WORK, "sc", NAME, "coverage", NAME)
        for i in range(3):
            hits = os.path.join(out, f"again-{i}")
            shutil.rmtree(hits, ignore_errors=True)
            os.makedirs(hits)
            run(f"sc-test-{round_}-{i}", ["swift", "test", "--skip-build", "--scratch-path", ".build"], cwd=copy, env={"SUPERCOV_OUT": hits})
            shutil.rmtree(hits)
        edit(round_ + 1)
        proto("coverage", f"sc-coverage-edit-{round_}", timeout=5400)
        restore()
        lcov = [os.path.join(OUT, n) for n in ("llvm-cov.lcov", "sc-cov.lcov")]
        if round_ == 0 and all(os.path.exists(p) for p in lcov):
            run("compare", [sys.executable, os.path.join(HERE, "compare.py"), *lcov, SRC, os.path.join(OUT, "compare.json")])
            show("compare")
        shutil.rmtree(os.path.join(out, "hits"), ignore_errors=True)


OPERATORS = "RelationalOperatorReplacement,ChangeLogicalConnector,SwapTernary,SwapBooleanLiteral,RemoveSideEffects"


def targets():
    return [w for f in SPEC.get("mutate", []) for w in ("--files", f)]


def sc_mutate():
    """The prototype's mutants: one build, only the tests that reach each."""
    out = proto("mutate", "sc-mutate", *targets(), "--operators", OPERATORS, "--control", timeout=7200)
    for name in ("mutants.json", "rejected.json", "summary.json"):
        if os.path.exists(os.path.join(out, name)):
            shutil.copy(os.path.join(out, name), os.path.join(OUT, "sc-mutate-" + name))
    shutil.rmtree(os.path.join(out, "hits"), ignore_errors=True)


def mutated_files():
    """The files of the comparison: those with a mutant of the prototype's."""
    return sorted({m["path"] for m in json.load(open(os.path.join(OUT, "sc-mutate-mutants.json")))})


MUTANT = re.compile(r"activeMutant == (\d+)\s*\{")


def enclosing(text, at):
    """The innermost of Muter's branches around a place in its mutated file."""
    for match in reversed(list(MUTANT.finditer(text, 0, at))):
        depth = 1
        for c in text[match.end():at]:
            depth += (c == "{") - (c == "}")
            if depth == 0:
                break
        if depth > 0:
            return int(match[1])
    return None


def commented(copy, pristine, wanted):
    """Writes the files with Muter's comments; returns the lines that were added, by file."""
    shifts = {}
    for name, data in pristine.items():
        out, added = [], []
        for i, line in enumerate(data.split(b"\n"), 1):
            if i in wanted.get(name, {}):
                out.append(b"// muter:disable next-line " + ", ".join(sorted(wanted[name][i])).encode())
                added.append(i)
            out.append(line)
        open(os.path.join(copy, name), "wb").write(b"\n".join(out))
        shifts[name] = added
    return shifts


def original(added, line):
    """A line of the commented file as a line of the original."""
    for i, a in enumerate(added):
        if a + i >= line:
            return line - i
    return line - len(added)


def muter_prepare(copy, files):
    """What a developer has to do before Muter can run: find the mutants that do not compile, and disable each by hand.

    The prototype's build knows most of them already, which saves rounds here, not to Muter's user.
    """
    pristine = {f: open(os.path.join(copy, f), "rb").read() for f in files}
    wanted = {}
    path = os.path.join(OUT, "sc-mutate-rejected.json")
    for name, keys in (json.load(open(path)) if os.path.exists(path) else {}).items():
        for key in keys:
            kind, *rest = key.split(":")
            if kind == "m" and name in pristine:
                wanted.setdefault(name, {}).setdefault(pristine[name][:int(rest[0])].count(b"\n") + 1, set()).add(rest[2])
    predicted = sum(len(v) for v in wanted.values())
    run("muter-init", [os.environ["MUTER"], "init"], cwd=copy)
    conf = os.path.join(copy, "muter.conf.yml")
    base = open(conf).read()
    others = [os.path.relpath(os.path.join(f, n), copy) for f, _, names in os.walk(copy) for n in names if n.endswith(".swift") and "/.build" not in f]
    others = ["/" + p for p in others if p not in pristine]
    listed = "exclude:\n" + "".join(f"- {json.dumps(p)}\n" for p in others)
    ok, rounds = False, 0
    for attempt in range(12):
        rounds += 1
        shifts = commented(copy, pristine, wanted)
        # A plan makes every operator's mutants, so the one that is not compared goes off for whole files.
        for name in pristine:
            whole = os.path.join(copy, name)
            text = open(whole, "rb").read()
            open(whole, "wb").write(b"// muter:disable SwapRangeOperator\n" + text)
        open(conf, "w").write(re.sub(r"exclude:\n(- .*\n)+", lambda _: listed, base))
        shutil.rmtree(copy + "_mutated", ignore_errors=True)
        run(f"muter-prepare-{attempt}-plan", [os.environ["MUTER"], "mutate-without-running", "--skip-coverage", "--skip-update-check"], cwd=copy, timeout=1800)
        found = [os.path.join(f, n) for f, _, names in os.walk(os.path.dirname(copy)) for n in names if n == "muter-mappings.json" and "/.build" not in f]
        if not found:
            break
        mutants = {m["id"]: (os.path.relpath(m["filePath"], copy + "_mutated"), m["range"]["start"]["line"], m["mutationOperatorId"]) for g in json.load(open(found[0]))["mappings"] for m in g["mappings"]}
        os.remove(found[0])
        code = run(f"muter-prepare-{attempt}-build", ["swift", "build", "--build-tests", "--scratch-path", os.path.join(os.path.dirname(copy), "build-m")], cwd=copy + "_mutated", timeout=1500)
        if code == 0:
            ok = True
            break
        text = re.sub(r"\x1b\[[0-9;]*m", "", open(os.path.join(OUT, f"muter-prepare-{attempt}-build.log"), errors="replace").read())
        new = 0
        for file, line, column in {(m[1], int(m[2]), int(m[3])) for m in re.finditer(r"^(/[^\n:]+\.swift):(\d+):(\d+): error: ", text, re.M)}:
            if "_mutated/" not in file:
                continue
            body = open(file, encoding="utf8", errors="replace").read()
            lines = body.split("\n")
            number = enclosing(body, sum(len(x) + 1 for x in lines[:line - 1]) + column)
            if number is None or number not in mutants:
                print("no mutant at", file, line, column, flush=True)
                continue
            name, at, operator = mutants[number]
            ops = wanted.setdefault(name, {}).setdefault(original(shifts[name], at - 1), set())
            new += operator not in ops
            ops.add(operator)
        if not new:
            break
    shifts = commented(copy, pristine, wanted)
    open(conf, "w").write(base)
    shutil.rmtree(copy + "_mutated", ignore_errors=True)
    shutil.rmtree(os.path.join(os.path.dirname(copy), "build-m"), ignore_errors=True)
    count = sum(len(v) for v in wanted.values())
    print(json.dumps({"muter builds": ok, "rounds": rounds, "comments": count, "of them known from the prototype": predicted, "files": len(wanted)}), flush=True)
    json.dump({"builds": ok, "rounds": rounds, "comments": count, "predicted": predicted, "lines": {n: {l: sorted(o) for l, o in v.items()} for n, v in wanted.items()}}, open(os.path.join(OUT, "muter-prepare.json"), "w"), indent=0)
    return shifts


def muter_run():
    """Muter on the same files and operators, first with its own default of one worker, then with as many as the prototype."""
    root, files = os.path.join(WORK, "muter"), mutated_files()
    shutil.rmtree(root, ignore_errors=True)
    limit = int(os.environ.get("MUTER_LIMIT", "5400"))
    for count in [int(w) for w in os.environ.get("MUTER_WORKERS", "2,1").split(",")]:
        folder = os.path.join(root, f"w{count}")
        copy = os.path.join(folder, NAME)
        shutil.copytree(SRC, copy, symlinks=True, ignore=lambda d, names: [n for n in names if n.startswith(".build")])
        if not os.path.exists(os.path.join(OUT, "muter-shifts.json")):
            json.dump(muter_prepare(copy, files), open(os.path.join(OUT, "muter-shifts.json"), "w"))
            if not json.load(open(os.path.join(OUT, "muter-prepare.json")))["builds"]:
                limit = min(limit, 1500)
            shutil.copytree(copy, os.path.join(root, "ready"), symlinks=True, ignore=lambda d, names: [n for n in names if n.startswith(".build")])
        else:
            shutil.rmtree(copy)
            shutil.copytree(os.path.join(root, "ready"), copy, symlinks=True)
        conf = os.path.join(copy, "muter.conf.yml")
        text = open(conf).read()
        extra = SPEC.get("tests", [])
        text = text.replace("arguments:\n- test\n", "arguments:\n- test\n" + "".join(f"- {w}\n" for w in extra))
        open(conf, "w").write(text + f"mutationTestWorkers: {count}\n")
        report = os.path.join(OUT, f"muter-{count}.json")
        run(f"muter-run-{count}", [os.environ["MUTER"], "run", *[w for f in files for w in ("--files-to-mutate", f)], "--operators", *OPERATORS.split(","), "--format", "stryker", "--output", report,
                                  "--skip-update-check", "-c", conf], cwd=copy, timeout=limit)
        show(f"muter-run-{count}")
        for name in os.listdir(folder):
            if name.endswith("_logs"):
                subprocess.run(["tar", "czf", os.path.join(OUT, f"muter-{count}-logs.tgz"), "-C", folder, name])
        if os.path.exists(report):
            run(f"verdicts-{count}", [sys.executable, os.path.join(HERE, "verdicts.py"), report, os.path.join(OUT, "sc-mutate-mutants.json"),
                                      os.path.join(OUT, "muter-shifts.json"), os.path.join(OUT, f"verdicts-{count}.json")])
            show(f"verdicts-{count}")
        shutil.rmtree(folder, ignore_errors=True)
        if not os.path.exists(report):
            print("no report, so no second run", flush=True)
            break


XCMUTATE = {"equality-flip", "logical-connector", "boolean-literal", "ternary-swap", "side-effect-removal"}


def xcmutate_run():
    """xcmutate as its documentation runs it on Linux, on the same files, with its operators that match."""
    copy = os.path.join(WORK, "xcmutate", NAME)
    shutil.rmtree(os.path.dirname(copy), ignore_errors=True)
    shutil.copytree(SRC, copy, symlinks=True, ignore=lambda d, names: [n for n in names if n.startswith(".build")])
    subprocess.run("git config user.email bench@example.com; git config user.name bench; git config --global --add safe.directory '*'; git add -A; git commit -qm base --allow-empty", shell=True, cwd=copy)
    tool = os.environ["XCMUTATE"]
    run("xcmutate-help", [tool, "run", "--help"], cwd=copy)
    known = set(re.findall(r"`([a-z-]+)`", open(os.path.join(HERE, "xcmutate-operators.txt")).read()))
    off = [w for name in sorted(known - XCMUTATE) for w in ("--disable-operator", name)]
    only = [w for t in SPEC.get("only", []) for w in ("--only-testing", t)]
    run("xcmutate-run", [tool, "run", "--package", ".", "--runner", "swiftpm", "--workers", str(max(1, (os.cpu_count() or 2) // 2)), "--destination", "platform=Linux", *off, *only,
                         "--json-output", os.path.join(OUT, "xcmutate.json"), *mutated_files()], cwd=copy, timeout=int(os.environ.get("MUTER_LIMIT", "5400")))
    show("xcmutate-run")


clone()
subprocess.run("swift --version; nproc; grep -m1 'model name' /proc/cpuinfo; free -g | head -2", shell=True)
for leg in LEGS:
    print("==", leg, flush=True)
    globals()[leg.replace("-", "_")]()
