#!/usr/bin/env python3
"""One package of the Swift benchmark: Swift's usual tools and Supercov, one machine, in turns.

usage: run.py <package> <out> [coverage] [mutants | shared]

`coverage` times `swift test` as it is, with the compiler's own coverage and
under Supercov, each from nothing, again, and after an edit, and compares the
lines that llvm-cov and Supercov report.

`mutants` times Muter and Supercov on the same files, each from nothing, joins
their mutants by place and operator, and writes every one they disagree on into
the package by hand to see what `swift test` says of it.

`shared` starts with both tools' full reports, then times just the source
changes both tools make. Use it separately from `mutants`.

Needs SUPERCOV_BIN and MUTER, and Swift, git and Python. ROUNDS is how often
each is timed (default 3), WORK where the packages go.
"""
import json, os, re, shutil, signal, statistics, subprocess, sys, time

from verdicts import (Source, checked_selection, compare_round, measured_run, original, repeated,
                      shared_changes, snapshot, test_outcomes, test_totals, verify_counts,
                      verify_coverage, verify_record, verify_shared, verify_sources, verify_tests)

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


def supercov(at, selected=None, baseline=None):
    wanted = files() if selected is None else []
    if selected is None:
        asked = [word for file in wanted for word in ("--file", file)]
    else:
        asked = [word for change in sorted(selected) for word in ("--mutant", change)]
    # Vapor's own tests crash now and then, which leaves a tool nothing to
    # judge by: it starts anew then, here and with Muter, and only the time of
    # the run that was sound counts.
    for attempt in range(TRIES):
        fresh("supercov")
        assert not os.path.exists(os.path.join(SRC, ".supercov"))
        code = run(f"supercov-mutants-{at}", [SUPERCOV, "mutants", *asked, "--", "swift", "test", *TESTS])
        if code == 0:
            break
        # Keep the entire failed log before the next attempt starts.
        log = os.path.join(OUT, f"supercov-mutants-{at}")
        os.rename(log + ".log", f"{log}-failed-{attempt + 1}.log")
    else:
        raise SystemExit("supercov failed")
    text = said(f"supercov-mutants-{at}")
    measured = measured_run(text)
    query = [SUPERCOV, "runs", measured]
    rows = os.path.join(OUT, f"supercov-{at}.jsonl")
    subprocess.run([*query, "mutants", "--format", "jsonl", "--output", rows], cwd=SRC, check=True, stdout=subprocess.DEVNULL)
    with open(rows) as stream:
        judged = checked_selection(text, list(map(json.loads, stream)), set(wanted), selected)

    def page(offset):
        args = [*query, "test", "", "--limit", "0", "--offset", str(offset), "--json"]
        return json.loads(subprocess.check_output(args, cwd=SRC))

    tests = test_outcomes(measured, page, ROWS[-1]["xctest"] + ROWS[-1]["testing"], baseline)
    with open(os.path.join(SRC, ".supercov", "runs", measured, "strong-mutation.json")) as stream:
        record = json.load(stream)
    verify_record(measured, judged, record, tests)
    with open(os.path.join(OUT, f"checked-{at}.json"), "w") as stream:
        json.dump({"record": record, "tests": tests}, stream)
    return judged, tests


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
    return added, [name for name in files() if name not in left_out], wanted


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


def mutants(shared=False):
    rows, tests = supercov("warm")
    baseline = ROWS[-1]
    refused = [row for row in rows if (row.get("strong") or {}).get("status") in ("unviable", "error")]
    ready = os.path.join(WORK, "muter", "ready", NAME)
    shutil.rmtree(os.path.dirname(ready), ignore_errors=True)
    shutil.copytree(SRC, ready, symlinks=True, ignore=lambda _, names: [name for name in names if name.startswith(".build") or name == ".supercov"])
    added, chosen, disabled = prepare(ready, refused)
    selected = None
    if shared:
        # Keep setup outside the clock. Each tool sees the same package and
        # test command. Muter takes exclusions as comments, Supercov takes IDs.
        full = muter("warm", ready, chosen)
        selected, exclude, counts = shared_changes(full, rows, added)
        chosen = sorted(set(selected.values()))
        for name, line, operator in exclude:
            disabled.setdefault(name, {}).setdefault(line, set()).add(operator)
        pristine = {name: open(os.path.join(SRC, name)).read() for name in chosen}
        verify_sources(full, pristine, added)
        added = commented(ready, pristine, disabled)
        SUMMARY["shared"] = {**counts, "selected": sorted(selected)}
        print(json.dumps(counts), flush=True)
    disputes = {}
    samples = []
    rounds = SUMMARY["rounds"] = []
    for at in range(ROUNDS):
        if at % 2:
            measured, _ = supercov(at, selected, tests)
            report = muter(at, ready, chosen)
        else:
            report = muter(at, ready, chosen)
            measured, _ = supercov(at, selected, tests)
        result = compare_round(at, report, measured, added, disputes)
        if shared:
            verify_sources(report, pristine, added)
            verify_shared(selected, measured, result["joined"])
            verify_counts(baseline, (row for row in ROWS if row["label"] == f"supercov-mutants-{at}"))
        samples.append(snapshot(report, measured, added))
        rounds.append(result)
        print(json.dumps(result), flush=True)
    SUMMARY["changed on repeat"] = repeated(samples)
    SUMMARY["shared seconds" if shared else "mutants seconds"] = {"muter": median("muter-mutants"), "supercov": median("supercov-mutants")}
    SUMMARY["differ"] = by_hand(list(disputes.values()))


def compare_builds():
    global SUPERCOV
    import hashlib
    from pathlib import Path
    from collections import Counter

    assert not os.environ.get("SUPERCOV_STRONG_WORKERS")
    assert subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=SRC, text=True).strip() == SPEC["commit"]
    # Warm each binary once. Reverse the order halfway to balance early
    # and late runs. Each run starts with a new Supercov workspace.
    # The next round clears the workspace after we read its driver summary.
    os.environ["SUPERCOV_STRONG_KEEP"] = "1"
    trials = SUMMARY["trials"] = []
    baseline = reference = None
    paths = {"before": os.environ["SUPERCOV_BEFORE"], "candidate": SUPERCOV}
    SUMMARY["binaries"] = {name: hashlib.sha256(Path(path).read_bytes()).hexdigest() for name, path in paths.items()}
    assert len(set(SUMMARY["binaries"].values())) == 2
    for at, build in enumerate(["before", "candidate", "before", "candidate", "candidate", "before"]):
        label = f"{at}-{build}"
        SUPERCOV = paths[build]
        rows, tests = supercov(label, baseline=baseline)
        baseline = tests
        outcomes = {r["id"]: r["strong"]["status"] for r in rows}
        assert outcomes and len(outcomes) == len(rows)
        if reference is None:
            reference = outcomes
        assert outcomes.keys() == reference.keys()
        schedules = []
        for f in (Path(SRC) / ".supercov").rglob("results.jsonl"):
            with f.open() as stream:
                for line in stream:
                    row = json.loads(line)
                    if row.get("summary") and row.get("driver") == "swift":
                        schedules.append(row)
        schedule, = schedules
        schedule["build"] = build
        assert schedule["mutants"] > 0 and schedule["mutantsMs"] > 0
        assert ROWS[-1]["label"] == f"supercov-mutants-{label}" and ROWS[-1]["code"] == 0
        trial = dict(label=label, warm=at < 2, seconds=ROWS[-1]["seconds"], schedule=schedule,
                     tests=len(tests), counts=Counter(outcomes.values()),
                     differences={k: [reference[k], status] for k, status in outcomes.items() if status != reference[k]})
        trials.append(trial)
        print(json.dumps(trial), flush=True)


if "mutants" in LEGS and "shared" in LEGS:
    raise SystemExit("use separate output directories for full and shared mutation runs")
os.makedirs(OUT, exist_ok=True)
os.makedirs(SRC, exist_ok=True)
for words in (["init", "-q"], ["remote", "add", "origin", f"https://github.com/{SPEC['repo']}.git"], ["fetch", "-q", "--depth", "1", "origin", SPEC["commit"]], ["checkout", "-q", "FETCH_HEAD"]):
    subprocess.run(["git", *words], cwd=SRC, check=True)
open(os.path.join(SRC, ".git/info/exclude"), "a").write(".build-*\n.supercov\n")
try:
    for leg in LEGS:
        {"compare-builds": compare_builds, "coverage": coverage, "mutants": mutants, "shared": lambda: mutants(shared=True)}[leg]()
finally:
    json.dump(SUMMARY, open(os.path.join(OUT, "summary.json"), "w"), indent=1)
print(json.dumps(SUMMARY, indent=1))
