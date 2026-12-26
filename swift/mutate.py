"""Runs every mutant of the rewritten copy against the tests that reach it."""
import concurrent.futures, json, os, re, shutil, signal, subprocess, sys, threading, time

from proto import MAC, read_hits, say


def bundles(project):
    """The test binaries, as SwiftPM lays them out."""
    root = os.path.join(project.copy, ".build")
    found = []
    base = os.path.realpath(subprocess.run(["swift", "build", "--show-bin-path", "--scratch-path", root], cwd=project.copy, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL).stdout.decode().strip())
    for name in sorted(os.listdir(base)):
        path = os.path.join(base, name)
        if MAC and name.endswith(".xctest"):
            found.append({"name": name[:-7], "bundle": path, "binary": os.path.join(path, "Contents/MacOS", name[:-7])})
        elif not MAC and name.endswith("-test-runner") and os.access(path, os.X_OK):
            found.append({"name": name[:-12], "runner": path})
        elif not MAC and name.endswith(".xctest") and os.path.isfile(path):
            found.append({"name": name[:-7], "runner": path})
    return base, found


def commands(bundle, xctests, tests):
    """What to start for the given tests: one command per library."""
    out = []
    if MAC:
        developer = subprocess.run(["xcode-select", "-p"], stdout=subprocess.PIPE).stdout.decode().strip()
        helper = os.path.join(developer, "Toolchains/XcodeDefault.xctoolchain/usr/libexec/swift/pm/swiftpm-testing-helper")
        if xctests:
            out.append([os.path.join(developer, "Platforms/MacOSX.platform/Developer/Library/Xcode/Agents/xctest"), "-XCTest", ",".join(xctests), bundle["bundle"]])
        if tests:
            out.append([helper, "--test-bundle-path", bundle["binary"], bundle["binary"], "--testing-library", "swift-testing", *filters(tests)])
    else:
        if xctests:
            out.append([bundle["runner"], ",".join(xctests)] if bundle["runner"].endswith(".xctest") else [bundle["runner"], "--testing-library", "xctest", ",".join(xctests)])
        if tests:
            out.append([bundle["runner"], "--testing-library", "swift-testing", *filters(tests)])
    return out


def filters(tests):
    out = []
    for test in tests:
        out += ["--filter", "^" + re.escape(test.split("(")[0]) + r"\("]
    return out


def split(name):
    """A recorded name as (library, what to pass on the command line)."""
    kind, _, rest = name.partition(":")
    if kind == "x":
        owner, _, case = rest.partition("|")
        method = case.strip("-[]").split(" ")[-1].split(".")[-1]
        return "x", f"{owner}/{method}"
    return "t", rest.rsplit("/", 1)[0] if rest.count("/") > 1 and ".swift:" in rest else rest


def run(project, prepare):
    if not prepare(project) or project.options.get("build-only"):
        return 1
    env = {**os.environ, "LLVM_PROFILE_FILE": "/dev/null"}
    if MAC:
        developer = subprocess.run(["xcode-select", "-p"], stdout=subprocess.PIPE).stdout.decode().strip()
        platform = os.path.join(developer, "Platforms/MacOSX.platform/Developer")
        env |= {"DYLD_FRAMEWORK_PATH": f"{platform}/Library/Frameworks", "DYLD_LIBRARY_PATH": f"{platform}/usr/lib"}
    base, found = project.bundles() if hasattr(project, "bundles") else bundles(project)
    say("bundles", json.dumps(found))
    env |= project.launch_env(base) if hasattr(project, "launch_env") else {}
    start_with = getattr(project, "commands", commands)
    whole = project.whole if hasattr(project, "whole") else lambda more: (["swift", "test", "--skip-build", "--scratch-path", os.path.join(project.copy, ".build")], {**os.environ, **more})
    # The baseline, which also says which test reaches which mutant.
    hits = os.path.join(project.out, "hits")
    shutil.rmtree(hits, ignore_errors=True)
    os.makedirs(hits)
    start = time.monotonic()
    log = os.path.join(project.out, "baseline.log")
    with open(log, "wb") as out:
        cmd, with_ = whole({"SUPERCOV_OUT": hits})
        code = subprocess.run(cmd, cwd=project.copy, env=with_, stdout=out, stderr=subprocess.STDOUT).returncode
    project.times["baseline"] = baseline = round(time.monotonic() - start, 2)
    if code != 0:
        say("the tests fail without mutants:", open(log, errors="replace").read()[-1500:])
        return 1
    seconds = durations(open(log, errors="replace").read())
    reached = {}
    for _, test, slots in read_hits(hits):
        for slot in slots:
            reached.setdefault(slot, set()).add(test)
    mutants = []
    for path, entry in sorted(project.state["files"].items()):
        for record in entry["records"]:
            if not record.startswith("M "):
                continue
            _, a, b, c, d, number, reach, operator, style, before, after = record.split(" ")
            mutants.append({"path": path, "line": int(a), "column": int(b), "endLine": int(c), "endColumn": int(d), "id": entry["base"] + int(number),
                            "reach": entry["base"] + int(reach), "operator": operator, "style": style, "before": before, "after": after})
    only = project.options.get("only")
    if only:
        chosen = {tuple(x) for x in json.load(open(only))}
        mutants = [m for m in mutants if (m["path"], m["line"], m["column"], m["operator"]) in chosen]
    workers = int(project.options.get("jobs") or max(1, (os.cpu_count() or 2) // 2))
    limit = max(10.0, 3 * baseline)
    done, lock, proved = [0], threading.Lock(), {}
    # Two whole runs at once would wait for each other's lock on the build folder, and run into the limit.
    turn = threading.Lock()

    def everything(on):
        cmd, with_ = whole(on)
        with turn:
            result = one(cmd, project.copy, with_, limit, 1)
        return "survived" if result == 0 else result if isinstance(result, str) else "killed"

    def switch(number):
        return {"SUPERCOV_MUTANT": number, "SIMCTL_CHILD_SUPERCOV_MUTANT": number}

    def sound(cmd, count):
        """Whether the same tests pass with no mutant on. Asked once per set of tests, and only after a failure.

        Tests that share state across suites can fail in a subset although the whole run passes.
        """
        with lock:
            answer, mine = proved.get(tuple(cmd)), False
            if answer is None:
                answer, mine = proved.setdefault(tuple(cmd), concurrent.futures.Future()), True
        if mine:
            answer.set_result(one(cmd, project.copy, {**env, **switch("4294967295")}, limit, count) == 0)
        return answer.result()

    def split_up(by, alone):
        """One command per library, or one per suite."""
        todo = []
        for (module, kind), names in sorted(by.items(), key=lambda kv: sum(s for s, _ in kv[1])):
            bundle = next((b for b in found if b["name"] == module), found[0] if len(found) == 1 else None)
            if bundle is None:
                bundle = next((b for b in found if re.sub(r"\W", "_", b["name"]) == module), None)
            names = [n for _, n in sorted(names)]
            suites = {}
            for name in names:
                suites.setdefault(name.rpartition("/")[0] or name if alone else "", []).append(name)
            for part in suites.values():
                todo += [(cmd, len(part)) for cmd in start_with(bundle, part if kind == "x" else [], part if kind == "t" else [])]
        return todo

    def judge(mutant, control=False):
        tests = {t for t in reached.get(mutant["reach"], ()) if t}
        outside = None in reached.get(mutant["reach"], ())
        mutant["tests"] = len(tests)
        if not tests and not outside:
            return mutant | {"status": "not reached", "seconds": 0}
        by = {}
        for test in tests:
            kind, name = split(test)
            by.setdefault((name.split(".")[0], kind), []).append((seconds.get(name.split(".")[-1], 0.0), name))
        start = time.monotonic()
        on = switch("4294967295" if control else str(mutant["id"]))

        def verdict(alone):
            """The verdict, and whether some failure there says nothing because the tests fail without a mutant too."""
            shaky = False
            for cmd, count in split_up(by, alone):
                result = one(cmd, project.copy, {**env, **on}, limit, count)
                if result != 0:
                    if sound(cmd, count):
                        return result if isinstance(result, str) else "killed", shaky
                    shaky = True
            return "survived", shaky

        if outside and not tests:
            status = everything(on)
        else:
            status, shaky = verdict(False)
            if shaky and status == "survived":
                mutant["alone"] = True
                status, shaky = verdict(True)
                if shaky and status == "survived":
                    status = "unstable"
            if outside and status == "survived":
                # Something outside any test reached it too, such as a program that a test started: only the whole run can tell.
                mutant["whole"] = True
                status = everything(on)
        with lock:
            done[0] += 1
            if done[0] % 100 == 0:
                say(f"{done[0]}/{len(mutants)}")
        return mutant | {"status": status, "seconds": round(time.monotonic() - start, 2)}

    start = time.monotonic()
    with concurrent.futures.ThreadPoolExecutor(workers) as pool:
        results = list(pool.map(judge, mutants))
    project.times["mutants"] = round(time.monotonic() - start, 2)
    # The same commands with no mutant on must all pass: otherwise a kill proves nothing.
    wrong = []
    if project.options.get("control"):
        start = time.monotonic()
        with concurrent.futures.ThreadPoolExecutor(workers) as pool:
            wrong = [r for r in pool.map(lambda m: judge(dict(m), True), mutants) if r["status"] not in ("survived", "not reached")]
        project.times["control"] = round(time.monotonic() - start, 2)
        for r in wrong[:20]:
            say("control failed:", json.dumps(r))
    counts = {}
    for r in results:
        counts[r["status"]] = counts.get(r["status"], 0) + 1
    rejected = {p: k for p, k in project.state["skip"].items() if k}
    summary = {"mutants": len(results), "status": counts, "workers": workers, "times": project.times, "rounds": [{k: r.get(k, 0) for k in ("seconds", "check", "errors")} for r in project.rounds],
               "rejected": sum(len(k) for k in rejected.values()), "slots": project.state["next"], "limit": limit, "control failures": len(wrong),
               "whole runs": sum(1 for r in results if r.get("whole")), "suites alone": sum(1 for r in results if r.get("alone")), "sets proved": len(proved), "sets that fail by themselves": sum(1 for f in proved.values() if not f.result())}
    json.dump(results, open(os.path.join(project.out, "mutants.json"), "w"), indent=0)
    json.dump(rejected, open(os.path.join(project.out, "rejected.json"), "w"), indent=0)
    json.dump(summary, open(os.path.join(project.out, "summary.json"), "w"), indent=1)
    say(json.dumps(summary))
    return 0


FAILED = re.compile(rb"(: error: |recorded an issue at|\xe2\x9c\x98 Test |Fatal error)")


RAN = re.compile(rb"Executed (\d+) tests?, with|Test run with (\d+) tests?")


def one(cmd, cwd, env, limit, expected):
    """Runs one test process and stops it at the first failure it reports.

    A pass counts only when the process says that it ran all the tests that it was given.
    """
    process = subprocess.Popen(cmd, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, start_new_session=True)
    late = threading.Timer(limit, lambda: end(process))
    late.start()
    failed, ran = False, 0
    try:
        for line in process.stdout:
            count = RAN.search(line)
            if count:
                ran = max(ran, int(count[1] or count[2]))
            if FAILED.search(line):
                failed = True
                end(process)
                break
        process.stdout.close()
        code = process.wait()
    finally:
        fired = not late.is_alive()
        late.cancel()
    if failed:
        return 1
    if fired:
        return "timeout"
    return "not run" if code == 0 and ran < expected else code


def end(process):
    try:
        os.killpg(process.pid, signal.SIGKILL)
    except (ProcessLookupError, PermissionError):
        pass


def durations(text):
    """Seconds by test name, from what the test libraries print."""
    out = {}
    for match in re.finditer(r"Test Case '(?:-\[)?(?:\w+\.)?(\w+)[ .](\w+)\]?' passed \(([\d.]+) seconds\)", text):
        out[f"{match[1]}/{match[2]}"] = float(match[3])
    for match in re.finditer(r"Test (\S+?)\(.*? passed after ([\d.]+) seconds", text):
        out[match[1]] = float(match[2])
    return out
