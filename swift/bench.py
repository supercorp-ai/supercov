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
    subprocess.run("find .build-cov -name '*.profdata' -o -name '*.profraw' -o -name '*.xctest' -o -name 'codecov' "
                   "| grep -v checkouts | head -50 > " + os.path.join(OUT, "cov-layout.txt"), shell=True, cwd=SRC)
    subprocess.run("swift build --show-bin-path --enable-code-coverage --scratch-path .build-cov >> "
                   + os.path.join(OUT, "cov-layout.txt"), shell=True, cwd=SRC)
    layout = open(os.path.join(OUT, "cov-layout.txt")).read().split("\n")
    print("\n".join(layout), flush=True)
    data = [p for p in layout if p.endswith(".profdata")]
    bins = [p for p in layout if p.endswith(".xctest")]
    files = [p for b in bins for p in ([os.path.join(SRC, b)] if os.path.isfile(os.path.join(SRC, b)) else [])]
    if data and files:
        objects = [files[0]] + [x for f in files[1:] for x in ("-object", f)]
        ignore = ["-ignore-filename-regex", r"\.build-cov|/Tests/|\.derived|DerivedSources"]
        run("llvm-cov-lcov", ["sh", "-c", 'llvm-cov export -format=lcov "$@" > ' + os.path.join(OUT, "llvm-cov.lcov"), "x",
                              *objects, "-instr-profile", os.path.join(SRC, data[0]), *ignore])
        run("llvm-cov-report", ["llvm-cov", "report", *objects, "-instr-profile", os.path.join(SRC, data[0]), *ignore])
        run("llvm-cov-json", ["sh", "-c", 'llvm-cov export -format=text "$@" | gzip > ' + os.path.join(OUT, "llvm-cov.json.gz"), "x",
                              *objects, "-instr-profile", os.path.join(SRC, data[0]), *ignore])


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


clone()
subprocess.run("swift --version; nproc; grep -m1 'model name' /proc/cpuinfo; free -g | head -2", shell=True)
for leg in LEGS:
    print("==", leg, flush=True)
    globals()[leg.replace("-", "_")]()
