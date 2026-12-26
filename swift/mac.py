#!/usr/bin/env python3
"""The Swift trial on one Xcode project: Alamofire's macOS scheme, two suites that need no server, two files, every tool on one Mac.

usage: mac.py <out> <leg>...
"""
import json, os, re, resource, shutil, signal, subprocess, sys, time

HERE = os.path.dirname(os.path.abspath(__file__))
OUT, LEGS = os.path.abspath(sys.argv[1]), sys.argv[2:]
WORK = os.path.abspath(os.environ.get("WORK", "work-mac"))
SRC = os.path.join(WORK, "Alamofire")
COMMIT = "e2b7fd322870326a017e5612c99d66862e4256d2"
FILES = ["Source/Features/URLEncodedFormEncoder.swift", "Source/Core/HTTPHeaders.swift"]
SUITES = ["Alamofire macOS Tests/HTTPHeadersTests", "Alamofire macOS Tests/URLEncodedFormEncoderTests"]
OPERATORS = "RelationalOperatorReplacement,ChangeLogicalConnector,SwapTernary,SwapBooleanLiteral,RemoveSideEffects"
PROJECT = ["-project", "Alamofire.xcodeproj", "-scheme", "Alamofire macOS", "-destination", "platform=macOS,arch=arm64"]
ONLY = [f"-only-testing:{s}" for s in SUITES]
ROWS = []
os.makedirs(OUT, exist_ok=True)
os.makedirs(WORK, exist_ok=True)


def run(label, cmd, cwd=None, env=None, timeout=1800, tail=12):
    before, start = resource.getrusage(resource.RUSAGE_CHILDREN), time.monotonic()
    log = os.path.join(OUT, label + ".log")
    with open(log, "wb") as out:
        try:
            proc = subprocess.Popen(cmd, cwd=cwd or SRC, env={**os.environ, **(env or {})}, stdout=out, stderr=subprocess.STDOUT, start_new_session=True)
        except OSError as error:
            print(label, error, flush=True)
            return "missing"
        try:
            code = proc.wait(timeout)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait()
            code = "timeout"
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    row = {"label": label, "wall": round(time.monotonic() - start, 2), "cpu": round(after.ru_utime + after.ru_stime - before.ru_utime - before.ru_stime, 2), "code": code}
    ROWS.append(row)
    print(json.dumps(row), flush=True)
    json.dump(ROWS, open(os.path.join(OUT, "rows.json"), "w"), indent=1)
    if code != 0 or tail > 12:
        print("".join("    " + line[:300] + "\n" for line in open(log, errors="replace").read().splitlines()[-max(tail, 25):]), flush=True)
    return code


def clone(to=SRC):
    if os.path.isdir(to):
        return to
    os.makedirs(to)
    for cmd in (["git", "init", "-q"], ["git", "remote", "add", "origin", "https://github.com/Alamofire/Alamofire.git"], ["git", "fetch", "-q", "--depth", "1", "origin", COMMIT], ["git", "checkout", "-q", "FETCH_HEAD"]):
        subprocess.run(cmd, cwd=to, check=True)
    return to


def edit(tag):
    path = os.path.join(SRC, FILES[0])
    text = open(path).read().split("\n// bench edit\n")[0]
    open(path, "w").write(text + f"\n// bench edit\nfileprivate func __benchEdit() -> Int {{ {tag} }}\n")


def restore():
    subprocess.run(["git", "checkout", "-q", "--", "."], cwd=SRC, check=True)


def xcode(name, *words):
    return ["xcodebuild", *PROJECT, "-testPlan", "macOS", "-derivedDataPath", os.path.join(WORK, "dd-" + name), "-quiet", *words]


def proto(mode, label, *words, timeout=2400):
    out = os.path.join(OUT, "sc-" + mode)
    run(label, [sys.executable, os.path.join(HERE, "xcode.py"), mode, SRC, out, "--work", os.path.join(WORK, "sc"), "--project", "Alamofire.xcodeproj", "--scheme", "Alamofire macOS", "--destination", "platform=macOS,arch=arm64",
                "--plan", "macOS", "--sources", "Source", "--hook", "Tests/HTTPHeadersTests.swift", *[w for s in SUITES for w in ("--only-testing", s)], *words], cwd=WORK, timeout=timeout, tail=30)
    return out


def coverage():
    """Clean builds, test runs that take turns, a rebuild after one edit: plain, Xcode's own coverage, the prototype."""
    flags = {"plain": [], "cov": ["-enableCodeCoverage", "YES"]}
    for name, extra in flags.items():
        run(f"{name}-build", xcode(name, *extra, "build-for-testing"))
    out = proto("coverage", "sc-build")
    for name in ("supercov.lcov", "summary.json", "tests.json"):
        if os.path.exists(os.path.join(out, name)):
            shutil.copy(os.path.join(out, name), os.path.join(OUT, "sc-" + name))
    copy = os.path.join(WORK, "sc/coverage/Alamofire")
    log = open(os.path.join(HERE, "xcode.py")).read()
    sys.path.insert(0, HERE)
    import xcode as driver
    options = driver.options_of(["--work", os.path.join(WORK, "sc"), "--project", "Alamofire.xcodeproj", "--scheme", "Alamofire macOS", "--destination", "platform=macOS,arch=arm64", "--plan", "macOS", "--sources", "Source",
                                 "--hook", "Tests/HTTPHeadersTests.swift", *[w for s in SUITES for w in ("--only-testing", s)]])
    project = driver.Xcode(SRC, out, "coverage", options)
    project.runtime = os.path.join(project.work, "coverage", "runtime")
    for i in range(5):
        for name, extra in flags.items():
            run(f"{name}-test-{i}", xcode(name, *extra, *ONLY, "test-without-building"))
        hits = os.path.join(out, "again")
        shutil.rmtree(hits, ignore_errors=True)
        os.makedirs(hits)
        cmd, env = project.whole({"SUPERCOV_OUT": hits})
        run(f"sc-test-{i}", [*cmd, "-quiet"], cwd=copy, env=env)
    edit(1)
    for name, extra in flags.items():
        run(f"{name}-edit", xcode(name, *extra, "build-for-testing"))
    proto("coverage", "sc-edit", "--build-only")
    restore()
    found = subprocess.run(["find", os.path.join(WORK, "dd-cov/Build/ProfileData"), "-name", "Coverage.profdata"], stdout=subprocess.PIPE).stdout.decode().split()
    binary = os.path.join(WORK, "dd-cov/Build/Products/Debug/Alamofire.framework/Versions/A/Alamofire")
    if found and os.path.exists(binary):
        lcov = os.path.join(OUT, "llvm-cov.lcov")
        run("llvm-cov", ["sh", "-c", 'xcrun llvm-cov export -format=lcov "$1" -instr-profile "$2" > "$3"', "x", binary, max(found, key=os.path.getmtime), lcov])
        run("compare", [sys.executable, os.path.join(HERE, "compare.py"), lcov, os.path.join(OUT, "sc-supercov.lcov"), SRC, os.path.join(OUT, "compare.json")], tail=60)


def mutate():
    out = proto("mutate", "sc-mutate", *[w for f in FILES for w in ("--files", f)], "--operators", OPERATORS, "--control")
    for name in ("mutants.json", "rejected.json", "summary.json"):
        if os.path.exists(os.path.join(out, name)):
            shutil.copy(os.path.join(out, name), os.path.join(OUT, "sc-mutate-" + name))


def muter():
    copy = clone(os.path.join(WORK, "muter/Alamofire"))
    tool = os.environ["MUTER"]
    run("muter-init", [tool, "init"], cwd=copy)
    conf = os.path.join(copy, "muter.conf.yml")
    if os.path.exists(conf):
        shutil.copy(conf, os.path.join(OUT, "muter-init.conf.yml"))
        print(open(conf).read(), flush=True)
    words = [*PROJECT, "-testPlan", "macOS", *ONLY, "test"]
    open(conf, "w").write("arguments:\n" + "".join(f"- {json.dumps(w)}\n" for w in words) + "executable: /usr/bin/xcodebuild\nexclude: []\n")
    report = os.path.join(OUT, "muter.json")
    run("muter-run", [tool, "run", *[w for f in FILES for w in ("--files-to-mutate", f)], "--operators", *OPERATORS.split(","), "--format", "stryker", "--output", report, "--skip-update-check", "-c", conf], cwd=copy, timeout=3000, tail=45)
    json.dump({}, open(os.path.join(OUT, "no-shifts.json"), "w"))
    if os.path.exists(report) and os.path.exists(os.path.join(OUT, "sc-mutate-mutants.json")):
        run("muter-verdicts", [sys.executable, os.path.join(HERE, "verdicts.py"), report, os.path.join(OUT, "sc-mutate-mutants.json"), os.path.join(OUT, "no-shifts.json"), os.path.join(OUT, "verdicts.json")], tail=60)


XCMUTATE = {"equality-flip", "logical-connector", "boolean-literal", "ternary-swap", "side-effect-removal"}


def xcmutate():
    copy = clone(os.path.join(WORK, "xcmutate/Alamofire"))
    known = set(re.findall(r"`([a-z-]+)`", open(os.path.join(HERE, "xcmutate-operators.txt")).read()))
    off = [w for name in sorted(known - XCMUTATE) for w in ("--disable-operator", name)]
    for label, extra in (("xcmutate", []), ("xcmutate-reach", ["--shared-process", "--select-tests", "reach"]), ("xcmutate-one-each", ["--shared-process", "off"])):
        run(label, [os.environ["XCMUTATE"], "run", "--project", "Alamofire.xcodeproj", "--scheme", "Alamofire macOS", "--destination", "platform=macOS,arch=arm64", "--test-plan", "macOS", *[w for s in SUITES for w in ("--only-testing", s)], *off, *extra,
                    "--json-output", os.path.join(OUT, label + ".json"), *FILES], cwd=copy, timeout=2400, tail=45)


def smt():
    copy = clone(os.path.join(WORK, "smt/Alamofire"))
    for i, file in enumerate(FILES):
        run(f"smt-{i}", [os.environ["SMT"], "--project", "Alamofire.xcodeproj", "--scheme", "Alamofire macOS", "--destination", "platform=macOS,arch=arm64", "--target", "Alamofire macOS Tests", "--sources-path", file, "--build-timeout", "900", "--timing",
                         *[w for o in ("RelationalOperatorReplacement", "BooleanLiteralReplacement", "LogicalOperatorReplacement", "SwapTernary", "RemoveSideEffects") for w in ("--operator", o)],
                         "--output", os.path.join(OUT, f"smt-{i}.json")], cwd=copy, timeout=2400, tail=60)


def simulator():
    """The same two files in an iOS simulator: does the approach hold there, and what does each mutant cost?"""
    listed = json.loads(subprocess.check_output(["xcrun", "simctl", "list", "-j", "runtimes"]))["runtimes"]
    runtime = [r for r in listed if r["platform"] == "iOS" and r["isAvailable"]][-1]
    kind = next(d["identifier"] for d in runtime["supportedDeviceTypes"] if d["name"].startswith("iPhone 1"))
    device = subprocess.check_output(["xcrun", "simctl", "create", "supercov-trial", kind, runtime["identifier"]]).decode().strip()
    print(runtime["name"], kind, device, flush=True)
    run("sim-boot", ["xcrun", "simctl", "bootstatus", device, "-b"], timeout=900)
    suites = [s.replace("macOS", "iOS") for s in SUITES]
    shared = ["--work", os.path.join(WORK, "sc-sim"), "--project", "Alamofire.xcodeproj", "--scheme", "Alamofire iOS", "--destination", f"id={device}", "--sdk", "iphonesimulator", "--device", device, "--plan", "iOS",
              "--sources", "Source", "--hook", "Tests/HTTPHeadersTests.swift", *[w for s in suites for w in ("--only-testing", s)]]
    driver = os.path.join(HERE, "xcode.py")
    run("sim-coverage", [sys.executable, driver, "coverage", SRC, os.path.join(OUT, "sim-coverage"), *shared], cwd=WORK, timeout=1500, tail=30)
    run("sim-mutate", [sys.executable, driver, "mutate", SRC, os.path.join(OUT, "sim-mutate"), *shared, *[w for f in FILES for w in ("--files", f)], "--operators", OPERATORS, "--control"], cwd=WORK, timeout=1500, tail=30)
    dd = os.path.join(WORK, "sc-sim/mutate/DerivedData")
    for i in range(3):
        run(f"sim-xcodebuild-{i}", ["xcodebuild", "-project", "Alamofire.xcodeproj", "-scheme", "Alamofire iOS", "-destination", f"id={device}", "-testPlan", "iOS", "-derivedDataPath", dd, "-quiet", *[f"-only-testing:{s}" for s in suites], "test-without-building"],
            cwd=os.path.join(WORK, "sc-sim/mutate/Alamofire"))
    subprocess.run(["xcrun", "simctl", "delete", device])


clone()
subprocess.run("sw_vers; xcodebuild -version; swift --version; sysctl -n hw.ncpu machdep.cpu.brand_string; df -h . | tail -1", shell=True)
for leg in LEGS:
    print("==", leg, flush=True)
    try:
        globals()[leg]()
    except Exception as error:
        import traceback
        traceback.print_exc()
    sys.stdout.flush()
