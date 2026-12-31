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
SUPERCOV = os.environ["SUPERCOV_BIN"]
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


def median(prefix):
    times = [row["seconds"] for row in ROWS if row["code"] == 0 and re.fullmatch(re.escape(prefix) + r"-\d+(-\d+)?", row["label"])]
    return round(statistics.median(times), 1) if times else None


def in_turn(ways, at):
    return ways[at % len(ways):] + ways[:at % len(ways)]


def fresh(way):
    """Takes away what a way left, so that its next run is from nothing."""
    for name in {"plain": [".build-plain"], "llvm-cov": [".build-llvm-cov"], "supercov": [".supercov"]}[way]:
        shutil.rmtree(os.path.join(SRC, name), ignore_errors=True)


def edit(text):
    path = os.path.join(SRC, SPEC["edit"])
    before = open(path).read().split("\n// benchmark\n")[0]
    open(path, "w").write(before + (f"\n// benchmark\nfileprivate func __benchmark() -> Int {{ {text} }}\n" if text else ""))


def coverage():
    commands = {
        "plain": ["swift", "test", "--scratch-path", ".build-plain"],
        "llvm-cov": ["swift", "test", "--enable-code-coverage", "--scratch-path", ".build-llvm-cov"],
        "supercov": [SUPERCOV, "--", "swift", "test"],
    }
    ways = list(commands)
    for at in range(ROUNDS):
        for way in in_turn(ways, at):
            fresh(way)
            run(f"{way}-first-{at}", commands[way])
        for again in range(3):
            for way in in_turn(ways, at + again):
                run(f"{way}-again-{at}-{again}", commands[way])
        if at == 0:
            compare_lines()
        edit(at + 1)
        for way in in_turn(ways, at + 1):
            run(f"{way}-edit-{at}", commands[way])
        edit(None)
    verify_coverage(ROWS)
    SUMMARY["coverage"] = {step: {way: median(f"{way}-{step}") for way in ways} for step in ("first", "again", "edit")}


def compare_lines():
    """The lines that both report, of one run of each."""
    scratch = ["--scratch-path", ".build-llvm-cov"]
    base = os.path.realpath(subprocess.check_output(["swift", "build", "--show-bin-path", *scratch], cwd=SRC).decode().strip())
    objects = []
    for name in sorted(os.listdir(base)):
        path = os.path.join(base, name)
        if os.path.isfile(path) and not name.endswith((".json", ".o", ".a")):
            data = open(path, "rb").read()
            if data[:4] == b"\x7fELF" and b"__llvm_covmap" in data:
                objects += ["-object", path] if objects else [path]
    theirs, ours = (os.path.join(OUT, name) for name in ("llvm-cov.lcov", "supercov.lcov"))
    export = ["llvm-cov", "export", "-format=lcov", *objects, "-instr-profile", os.path.join(base, "codecov/default.profdata"), "-ignore-filename-regex", r"\.build|/Tests/|DerivedSources"]
    with open(theirs, "wb") as out:
        subprocess.run(export, cwd=SRC, stdout=out, check=True)
    subprocess.run([SUPERCOV, "runs", "report", "--format", "lcov", "--output", ours], cwd=SRC, check=True)
    run("lines", [sys.executable, os.path.join(HERE, "lines.py"), theirs, ours, SRC, os.path.join(OUT, "lines.json")])
    SUMMARY["lines"] = json.load(open(os.path.join(OUT, "lines.json")))["result"]


def files():
    found = []
    for place in SPEC["mutate"]:
        for folder, _, names in os.walk(os.path.join(SRC, place)):
            found += [os.path.relpath(os.path.join(folder, name), SRC) for name in names if name.endswith(".swift")]
    return sorted(found)


def supercov(at):
    asked = [word for file in files() for word in ("--file", file)]
    fresh("supercov")
    script = 'exec swift test "$@"'
    if version=="after":
        import shlex
        call = shlex.join(["python3", str(helper),NAME,os.path.join(OUT,"copy.jsonl")])
        script = 'if test -n "$SUPERCOV_SWIFT_PASS"; then '+call+' || exit 1; fi; '+script
    code=run(f"supercov-mutants-{at}", [SUPERCOV,"mutants",*asked,"--","sh","-c",script,"compare",*TESTS])
    for n,log in enumerate(glob.glob(os.path.join(SRC,".supercov","strong","*","swift","*.log"))):
        shutil.copyfile(log,os.path.join(OUT,f"build-{at}-{n}.log"))
    if code != 0:
        raise SystemExit("supercov failed")
    if version == "after":
        assert os.path.exists(os.path.join(OUT,"copy.jsonl"))
    rows = os.path.join(OUT, f"supercov-{at}.jsonl")
    subprocess.run([SUPERCOV, "runs", "latest", "mutants", "--format", "jsonl", "--output", rows], cwd=SRC, check=True, stdout=subprocess.DEVNULL)
    found = [json.loads(line) for line in open(rows)]
    wanted = set(files())
    return [row for row in found if row.get("file") in wanted]


def commented(copy, pristine, wanted):
    """Writes the files with Muter's comments, and returns the lines that were added."""
    added = {}
    for name, text in pristine.items():
        out, added[name] = [], []
        for number, line in enumerate(text.split("\n"), 1):
            if number in wanted.get(name, {}):
                out.append("// muter:disable next-line " + ", ".join(sorted(wanted[name][number])))
                added[name].append(number)
            out.append(line)
        open(os.path.join(copy, name), "w").write("\n".join(out))
    return added


def enclosing(text, at):
    """The mutant whose code of Muter's is around a place."""
    begin = text.rfind("\n", 0, at) + 1
    own = list(re.finditer(r"__SwiftMutator\.activeMutant == (\d+)", text[begin:(text.find("\n", at) + 1 or len(text) + 1) - 1]))
    if own:
        return int(min(own, key=lambda it: abs(it.start() - (at - begin)))[1])
    for match in reversed(list(re.finditer(r"activeMutant == (\d+)\s*\{", text[:at]))):
        depth = 1
        for letter in text[match.end():at]:
            depth += (letter == "{") - (letter == "}")
            if depth == 0:
                break
        if depth > 0:
            return int(match[1])
    return None


def prepare(copy, refused):
    """What a user has to do before Muter runs: turn off, by a comment, each of its mutants that does not compile.

    Supercov's list of what the compiler refused saves rounds here. It is not timed. Muter measures coverage first, as it does when
    it runs: from the index of that build it knows types, and makes mutants that it does not make without.
    """
    # On Linux `muter init` waits without end where it finds an Xcode project.
    for name in os.listdir(copy):
        if name.endswith(".xcodeproj") or name == "Xcode":
            shutil.rmtree(os.path.join(copy, name))
    run("muter-init", [os.environ["MUTER"], "init"], cwd=copy, timeout=300)
    conf = os.path.join(copy, "muter.conf.yml")
    arguments = "arguments:\n- test\n" + "".join(f"- {word}\n" for word in TESTS)
    base = open(conf).read().replace("arguments:\n- test\n", arguments)
    pristine = {name: open(os.path.join(copy, name)).read() for name in files()}
    wanted = {}
    for row in refused:
        wanted.setdefault(row["file"], {}).setdefault(row["span"]["start"][0], set()).add(row["mutator"])
    others = [os.path.relpath(os.path.join(folder, name), copy) for folder, _, names in os.walk(copy) if "/.build" not in folder for name in names if name.endswith(".swift")]
    others = ["/" + name for name in others if name not in pristine]
    left_out, builds = [], False
    for attempt in range(20):
        listed = "exclude:\n" + "".join(f"- {json.dumps(name)}\n" for name in others + ["/" + name for name in left_out])
        added = commented(copy, pristine, wanted)
        open(conf, "w").write(re.sub(r"exclude:\n(- .*\n)+", lambda _: listed, base))
        shutil.rmtree(copy + "_mutated", ignore_errors=True)
        run(f"muter-prepare-{attempt}-plan", [os.environ["MUTER"], "mutate-without-running", "--skip-update-check"], cwd=copy, timeout=1800)
        mapping = [os.path.join(folder, name) for folder, _, names in os.walk(os.path.dirname(copy)) if "/.build" not in folder for name in names if name == "muter-mappings.json"]
        if not mapping:
            break
        mutants = {one["id"]: (os.path.relpath(one["filePath"], copy + "_mutated"), one["range"]["start"]["line"], one["mutationOperatorId"]) for group in json.load(open(mapping[0]))["mappings"] for one in group["mappings"]}
        os.remove(mapping[0])
        label = f"muter-prepare-{attempt}-build"
        if run(label, ["swift", "build", "--build-tests", "--scratch-path", os.path.join(os.path.dirname(copy), "build")], cwd=copy + "_mutated", timeout=1200) == 0:
            builds = True
            break
        new, elsewhere = 0, set()
        for file, line, column in {(it[1], int(it[2]), int(it[3])) for it in re.finditer(r"^(/[^\n:]+\.swift):(\d+):(\d+): error: ", said(label), re.M)}:
            if "_mutated/" not in file:
                continue
            text = open(file, errors="replace").read()
            number = enclosing(text, sum(len(it) + 1 for it in text.split("\n")[:line - 1]) + column)
            if number not in mutants:
                elsewhere.add(os.path.relpath(file, copy + "_mutated"))
                continue
            name, at, operator = mutants[number]
            off = wanted.setdefault(name, {}).setdefault(original(added[name], at), set())
            new += operator not in off
            off.add(operator)
        # What Muter's own import breaks is no mutant's fault.
        more = [name for name in sorted(elsewhere) if name in pristine and name not in left_out]
        if not new and not more:
            break
        left_out += [] if new else more
    added = commented(copy, pristine, wanted)
    open(conf, "w").write(base + f"mutationTestWorkers: {max(1, (os.cpu_count() or 2) // 2)}\n")
    shutil.rmtree(copy + "_mutated", ignore_errors=True)
    shutil.rmtree(os.path.join(os.path.dirname(copy), "build"), ignore_errors=True)
    SUMMARY["muter prepared"] = {"builds": builds, "rounds": attempt + 1, "turned off": sum(len(off) for it in wanted.values() for off in it.values()), "files left out": left_out}
    print(json.dumps(SUMMARY["muter prepared"]), flush=True)
    return added, [name for name in files() if name not in left_out]


def muter(at, ready, chosen):
    report = os.path.join(OUT, f"muter-{at}.json")
    for _ in range(TRIES):
        if os.path.exists(report):
            os.unlink(report)
        if muter_once(at, ready, chosen, report) == 0:
            with open(report) as stream:
                return json.load(stream)
    raise SystemExit(f"Muter failed in round {at}")


def muter_once(at, ready, chosen, report):
    folder = os.path.join(WORK, "muter", str(at))
    shutil.rmtree(folder, ignore_errors=True)
    copy = os.path.join(folder, NAME)
    shutil.copytree(ready, copy, symlinks=True)
    code = run(f"muter-mutants-{at}", [os.environ["MUTER"], "run", *[word for name in chosen for word in ("--files-to-mutate", name)], "--format", "stryker", "--output", report, "--skip-update-check", "-c", os.path.join(copy, "muter.conf.yml")],
        cwd=copy, timeout=int(os.environ.get("MUTER_LIMIT", "7200")))
    shutil.rmtree(folder, ignore_errors=True)
    return code


def by_hand(differ):
    """What `swift test` says of each with nothing but the mutant in the package."""
    scratch = ["--scratch-path", ".build-hand"]
    test = ["swift", "test", *scratch, *TESTS]
    if run("hand-plain", test) != 0:
        raise SystemExit("swift test failed before applying any changes")
    verify_tests(ROWS)
    limit = max(120.0, 5 * ROWS[-1]["seconds"])
    for number, one in enumerate(differ):
        row, path = one.pop("row"), os.path.join(SRC, one["at"][0])
        source = open(path, "rb").read()
        begin, end = Source(source).span(row["span"])
        if source[begin:end].decode() != row["original"]:
            raise ValueError(f'source differs from the report for {row["id"]}')
        one |= {"original": row["original"], "replacement": row["replacement"], "by hand": []}
        try:
            open(path, "wb").write(source[:begin] + row["replacement"].encode() + source[end:])
            # A build on top of another misses the callers of some changed functions.
            shutil.rmtree(os.path.join(SRC, scratch[1]), ignore_errors=True)
            if run(f"hand-{number}-build", ["swift", "build", "--build-tests", *scratch]) != 0:
                one["by hand"].append("does not compile")
                continue
            for again in range(3):
                code = run(f"hand-{number}-test-{again}", test, timeout=limit)
                if code == 0:
                    verify_tests(ROWS)
                one["by hand"].append("survived" if code == 0 else "timeout" if code == "timeout" else "killed")
        finally:
            open(path, "wb").write(source)
    return differ


def mutants():
    rows = supercov("warm")
    refused = [row for row in rows if (row.get("strong") or {}).get("status") in ("unviable", "error")]
    ready = os.path.join(WORK, "muter", "ready", NAME)
    shutil.rmtree(os.path.dirname(ready), ignore_errors=True)
    shutil.copytree(SRC, ready, symlinks=True, ignore=lambda _, names: [name for name in names if name.startswith(".build") or name == ".supercov"])
    added, chosen = prepare(ready, refused)
    disputes = {}
    samples = []
    rounds = SUMMARY["rounds"] = []
    for at in range(ROUNDS):
        if at % 2:
            measured = supercov(at)
            report = muter(at, ready, chosen)
        else:
            report = muter(at, ready, chosen)
            measured = supercov(at)
        result = compare_round(at, report, measured, added, disputes)
        samples.append(snapshot(report, measured, added))
        rounds.append(result)
        print(json.dumps(result), flush=True)
    SUMMARY["changed on repeat"] = repeated(samples)
    SUMMARY["mutants seconds"] = {"muter": median("muter-mutants"), "supercov": median("supercov-mutants")}
    SUMMARY["differ"] = by_hand(list(disputes.values()))


os.makedirs(OUT, exist_ok=True)
os.makedirs(SRC, exist_ok=True)
for words in (["init", "-q"], ["remote", "add", "origin", f"https://github.com/{SPEC['repo']}.git"], ["fetch", "-q", "--depth", "1", "origin", SPEC["commit"]], ["checkout", "-q", "FETCH_HEAD"]):
    subprocess.run(["git", *words], cwd=SRC, check=True)
open(os.path.join(SRC, ".git/info/exclude"), "a").write(".build-*\n.supercov\n")
try:
    counts = ["before", "after"]

    reference = {}
    totals = []
    for at, version in enumerate(counts):
        assert NAME in ("vapor", "swift-algorithms")
        import pathlib
        helper = pathlib.Path("/work/copy.py")
        helper.write_text(r"""from pathlib import Path
import json,shutil,time,os,sys
start=time.monotonic()
root=Path('/work')/sys.argv[1]
record=Path(sys.argv[2])
def tell(**details):
    with record.open('a') as log:
        print(json.dumps(details),file=log)
(kept,)=list((root/'.supercov/cache/swift/kept').glob('*-Coverage'))
before = kept/'.build'
after = Path.cwd()/'.build'
assert before.is_dir() and not after.exists()
inter=before/'out/Intermediates.noindex'
projects=[p.name for p in inter.glob('*.build')]
main=root.name+'.build'
tell(projects=projects, main=main, directories=sorted(p.name for p in before.iterdir()))
assert main in projects and len(projects)>1
modules=set()
for folder in (inter/main).glob('*/*.build'):
    modules.add(folder.name.split('-product-')[0].removesuffix('-t.build').removesuffix('-p.build').removesuffix('.build'))
assert modules
tell(modules=sorted(modules))
def omit(directory,names):
    d=Path(directory)
    if d==before:
        return [s for s in names if s not in ('out','repositories','checkouts','artifacts','workspace-state.json')]
    if d==inter:
        return [main]
    if d==before/'out/Products':
        return []
    if d.parent==before/'out/Products':
        skip=[n for n in names if n.startswith(('Vapor','Supercov','Algorithms','SwiftAlgorithms','libVapor','libSupercov','libAlgorithms','libSwiftAlgorithms')) or n.endswith(('test-runner','.xctest')) or n.split('.')[0] in modules]
        tell(skipped=sorted(skip), products=sorted(names))
        return skip
    return []
shutil.copytree(before,after,symlinks=True,ignore=omit)
assert not (after/'out/Intermediates.noindex'/main).exists()
assert not list((after/'out/Products').glob('*/*-test-runner'))
tell(seconds=time.monotonic()-start)
""")
        rows = supercov(f"{at}-{version}")
        schedules = []
        planned=set()
        for path in glob.glob(os.path.join(SRC,".supercov","**","results.jsonl"),recursive=True):
            for line in open(path):
                entry = json.loads(line)
                if entry.get("summary"):
                    schedules.append(entry)
                    plan=json.load(open(os.path.join(os.path.dirname(path),"plan.json")))
                    planned.update(m["file"] for m in plan["mutants"])
                    by_id = {m["id"]: m for m in plan["mutants"]}
                    selection={}
                    for row in rows:
                        key=row["id"]
                        if key not in by_id:
                            continue
                        tests=by_id[key]["candidates"]
                        reasons=sorted(c["reason"] for c in tests)
                        direct=[plan["tests"][c["test"]]["name"] for c in tests if c["reason"] in ("unknown","infected")]
                        entry={"direct":len(direct),"reasons":{r:reasons.count(r) for r in set(reasons)}, "selected":row["strong"].get("tests",0)}
                        if "FileIO.swift:" in key or len(direct)!=entry["selected"]:
                            entry["names"]=direct
                        selection[key]=entry
                    json.dump(selection, open(os.path.join(OUT,f"selection-{at}-{version}.json"), "w"),indent=1)
        outcomes = {r["id"]: (r.get("strong") or {}).get("status") for r in rows}
        assert len(rows)==len(outcomes) and outcomes and None not in outcomes.values()
        if not reference:
            reference = outcomes
        assert outcomes.keys()==reference.keys()
        totals.append(ROWS[-1]["bundles"])
        assert totals[0]==totals[-1] and any(ROWS[-1][k] for k in ("testing","xctest"))
        delta={key:[reference[key], value] for key,value in outcomes.items() if reference[key]!=value}
        workspace = os.path.join(SRC,".supercov","workspaces","workspace",NAME,".supercov")
        state = json.load(open(os.path.join(workspace,"swift","root","state.json")))
        built = set(state["files"])
        assert len(schedules)==1 and built and planned and planned <= built
        if version=="after":
            allowed=set(json.load(open(os.path.join(workspace,"swift-files.json"))))
            assert planned==allowed==built
        job = said(f"supercov-mutants-{at}-{version}")
        covered = float(re.findall(r"publication=\S+ total=([\d.]+)ms",job)[0])
        summary = schedules[0]
        outside = round(ROWS[-1]["seconds"]-(covered+summary["baselineMs"]+summary["mutantsMs"])/1000,3)
        SUMMARY[at] = {"schedules": schedules, "version": version, "seconds": ROWS[-1]["seconds"], "different":delta,"coverageMs":covered,"outside":outside,"planned":sorted(planned),"built":sorted(built)}
        print("selection",len(planned),len(built),"total",ROWS[-1]["seconds"],"delta",delta,flush=True)
        if version=="after":
            for key,entry in selection.items():
                if ":193:" in key and key.startswith("Sources/Vapor/Utilities/FileIO.swift"):
                    print("callback",entry,outcomes[key],flush=True)
    for key, one in SUMMARY.items():
        if isinstance(key, int):
            assert not one["different"], (key,one["different"])
finally:
    json.dump(SUMMARY, open(os.path.join(OUT, "summary.json"), "w"), indent=1)
