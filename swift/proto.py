#!/usr/bin/env python3
"""Supercov's Swift trial: coverage and mutation testing of a SwiftPM package.

usage: proto.py coverage <package> <out> [option]...
       proto.py mutate   <package> <out> [option]...

  --work <dir>        where the rewritten copy lives (default <out>/work)
  --files <glob>      only these sources, by path in the package; repeatable
  --operators <a,b>   mutation operators
  --only <file>       JSON list of [path, line, column, operator]: only these mutants
  --jobs <n>          test processes at once (default: half the CPUs)
  --no-parallel       run Swift Testing tests one at a time
  --build-only        stop when the copy builds
  --control           run every mutant's tests again with no mutant on: all must pass

Nothing in <package> is written.
"""
import concurrent.futures, fnmatch, json, mmap, os, re, shlex, shutil, subprocess, sys, time

HERE = os.path.dirname(os.path.abspath(__file__))
MAC = sys.platform == "darwin"
ANSI = re.compile(r"\x1b\[[0-9;]*m")
TESTS = 4096
MARK = "\n// Added by Supercov's Swift trial.\n"


def say(*words):
    print(*words, flush=True)


def tool():
    found = os.environ.get("SCSWIFT")
    if found:
        return found
    for kind in ("release", "debug"):
        path = os.path.join(HERE, "tool", ".build", kind, "scswift")
        if os.path.exists(path):
            return path
    sys.exit("scswift is not built")


def capture(cmd, cwd=None, env=None):
    done = subprocess.run(cmd, cwd=cwd, env={**os.environ, **(env or {})}, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if done.returncode != 0:
        raise RuntimeError(f"{' '.join(cmd)}: {done.stderr.decode(errors='replace')[-2000:]}")
    return done.stdout.decode(errors="replace")


class Project:
    def __init__(self, package, out, mode, options):
        self.package, self.out, self.mode, self.options = os.path.abspath(package), os.path.abspath(out), mode, options
        self.work = os.path.abspath(options.get("work") or os.path.join(out, "work"))
        self.copy = os.path.join(self.work, mode, os.path.basename(self.package))
        self.state_path = os.path.join(self.work, mode + ".json")
        self.times = {}
        self.plain = set()
        self.state = {"next": 16, "files": {}, "skip": {}}
        os.makedirs(self.out, exist_ok=True)
        os.makedirs(self.copy, exist_ok=True)
        if os.path.exists(self.state_path):
            self.state = json.load(open(self.state_path))

    def timed(self, name, work):
        start = time.monotonic()
        try:
            return work()
        finally:
            self.times[name] = round(self.times.get(name, 0) + time.monotonic() - start, 2)

    # The copy

    def mirror(self):
        """Copies what changed. A rewritten source is left alone unless its original changed."""
        seen, self.dirty = set(), set()
        stamps = self.state.setdefault("stamps", {})
        for folder, dirs, names in os.walk(self.package):
            dirs[:] = [d for d in dirs if d != ".git" and not d.startswith(".build") and d != ".swiftpm"]
            rel = os.path.relpath(folder, self.package)
            os.makedirs(os.path.join(self.copy, rel), exist_ok=True)
            for d in list(dirs):
                if os.path.islink(os.path.join(folder, d)):
                    names.append(d)
                    dirs.remove(d)
            for name in names:
                path = os.path.normpath(os.path.join(rel, name))
                source, target = os.path.join(folder, name), os.path.join(self.copy, path)
                info = os.lstat(source)
                stamp = [info.st_mtime_ns, info.st_size]
                seen.add(path)
                if stamps.get(path) == stamp and os.path.lexists(target):
                    continue
                stamps[path] = stamp
                self.dirty.add(path)
                if os.path.islink(source):
                    if os.path.lexists(target):
                        os.remove(target)
                    os.symlink(os.readlink(source), target)
                elif not path.endswith(".swift") or os.path.basename(path).startswith("Package"):
                    shutil.copy2(source, target)
                else:
                    self.plain.add(path)
        for path in set(stamps) - seen:
            del stamps[path]
            if os.path.lexists(os.path.join(self.copy, path)):
                os.remove(os.path.join(self.copy, path))

    def describe(self):
        key = {p: s for p, s in self.state["stamps"].items() if p.endswith(".swift") and "/" not in p or p == "Package.resolved"}
        files = sorted(self.state["stamps"])
        if self.state.get("described") != [key, files]:
            described = json.loads(capture(["swift", "package", "describe", "--type", "json"], self.package))
            dumped = json.loads(capture(["swift", "package", "dump-package"], self.package))
            self.state["package"] = {"targets": described["targets"], "settings": {t["name"]: t.get("settings", []) for t in dumped["targets"]}}
            self.state["config"] = json.loads(capture(["swiftc", "-frontend", "-print-static-build-config"]))
            self.state["described"] = [key, files]
        self.targets = self.state["package"]["targets"]

    def modules(self):
        """What `canImport` may answer yes to."""
        found = {t["c99name"] for t in self.targets} | {"Foundation", "XCTest", "Testing", "Dispatch", "Swift", "_Concurrency"}
        info = json.loads(capture(["swiftc", "-print-target-info"]))
        for root in info["paths"]["runtimeLibraryImportPaths"] + info["paths"].get("runtimeLibraryPaths", []):
            if os.path.isdir(root):
                found |= {n.split(".")[0] for n in os.listdir(root) if n.endswith(".swiftmodule")}
        if MAC:
            found |= {"Darwin", "AppKit", "CoreFoundation", "ObjectiveC", "Combine", "os", "SwiftUI", "CoreGraphics", "Security", "CryptoKit"}
        else:
            found |= {"Glibc"}
        return sorted(found)

    # Writing

    def wanted(self, path):
        globs = self.options.get("files")
        return not globs or any(fnmatch.fnmatch(path, g) for g in globs)

    def rewrite(self):
        """Writes the probes of every file that changed or whose rejected edits changed."""
        jobs, plain = [], []
        rejected = self.state["skip"]
        for target in self.targets:
            if target.get("module_type") != "SwiftTarget":
                plain += [os.path.join(target["path"], s) for s in target.get("sources", [])]
                continue
            defines = ["SWIFT_PACKAGE", "DEBUG"] + (["Xcode"] if MAC else [])
            for setting in self.state["package"]["settings"].get(target["name"], []):
                name = setting.get("kind", {}).get("define")
                if name:
                    defines.append(list(name.values())[0].split("=")[0] if isinstance(name, dict) else name)
            for source in target.get("sources", []):
                path = os.path.normpath(os.path.join(target["path"], source))
                if target["type"] not in ("library", "executable") or not self.wanted(path):
                    plain.append(path)
                    continue
                known = self.state["files"].get(path)
                if known and path not in self.dirty and known["skip"] == sorted(rejected.get(path, [])):
                    continue
                jobs.append({"path": path, "from": os.path.join(self.package, path), "to": os.path.join(self.copy, path), "defines": defines,
                             "skip": sorted(rejected.get(path, [])), **({"base": known["base"], "room": known["room"]} if known else {})})
        done = {j["path"] for j in jobs} | set(self.state["files"])
        for path in self.plain - done:
            shutil.copy2(os.path.join(self.package, path), os.path.join(self.copy, path))
        self.plain = set()
        if not jobs:
            return 0
        job = {"mode": self.mode if self.mode == "coverage" else "mutants", "files": jobs, "config": self.state["config"], "modules": self.modules(),
               "imports": "public import SupercovProbes; ", "operators": self.options.get("operators"), "next": self.state["next"],
               "map": os.path.join(self.work, "map.json"),
               "operatorFiles": [os.path.join(self.package, p) for p in self.state["files"] if p not in {j["path"] for j in jobs}] if len(jobs) < 50 else []}
        json.dump(job, open(os.path.join(self.work, "job.json"), "w"))
        done = subprocess.run([tool(), os.path.join(self.work, "job.json")], stderr=subprocess.PIPE)
        say(done.stderr.decode().strip())
        if done.returncode != 0:
            sys.exit("the rewriter failed")
        answer = json.load(open(job["map"]))
        self.state["next"] = answer["next"]
        for entry, j in zip(answer["files"], jobs):
            entry["skip"] = j["skip"]
            self.state["files"][entry["path"]] = entry
        return sum(1 for e in answer["files"] if e["changed"])

    def scaffold(self):
        """The runtime, the manifest's new targets and one more file per test target."""
        root = os.path.join(self.copy, "supercov-trial")
        slots = 1024
        while slots < self.state["next"] + 16:
            slots *= 2
        self.slots = slots
        put(os.path.join(root, "Runtime/include/sc.h"), open(os.path.join(HERE, "rt/sc.h")).read())
        put(os.path.join(root, "Runtime/include/module.modulemap"), 'module SupercovRuntime { header "sc.h" export * }\n')
        put(os.path.join(root, "Runtime/sc.c"), open(os.path.join(HERE, "rt/sc.c")).read())
        put(os.path.join(root, "Runtime/sc_config.h"), f"#define SC_SLOTS {slots}\n#define SC_TESTS {TESTS}\n")
        put(os.path.join(root, "Probes/SupercovProbes.swift"), open(os.path.join(HERE, "rt/SupercovProbes.swift")).read())
        names = [t["name"] for t in self.targets if t.get("module_type") == "SwiftTarget" and t["type"] in ("library", "executable", "test")]
        added = MARK + f"""for target in package.targets where {json.dumps(names)}.contains(target.name) {{
  target.dependencies += ["SupercovProbes", "SupercovRuntime"]
}}
package.targets += [
  .target(name: "SupercovRuntime", path: "supercov-trial/Runtime", publicHeadersPath: "include", cSettings: [.unsafeFlags(["-O2"])]),
  .target(name: "SupercovProbes", dependencies: ["SupercovRuntime"], path: "supercov-trial/Probes"),
]
"""
        for name in os.listdir(self.package):
            if name.startswith("Package") and name.endswith(".swift"):
                put(os.path.join(self.copy, name), open(os.path.join(self.package, name)).read() + added)
        for target in self.targets:
            if target["type"] == "test" and target.get("module_type") == "SwiftTarget":
                put(os.path.join(self.copy, target["path"], "SupercovTrial.swift"), open(os.path.join(HERE, "rt/SupercovTests.swift")).read())

    def save(self):
        json.dump(self.state, open(self.state_path, "w"))

    # Building

    def build(self):
        """Builds the copy, taking out what the compiler rejects until it builds."""
        self.rounds = []
        scratch = os.path.join(self.copy, ".build")
        if not os.path.exists(os.path.join(scratch, "workspace-state.json")):
            self.timed("resolve", lambda: capture(["swift", "package", "--scratch-path", scratch, "resolve"], self.copy))
        for attempt in range(40):
            log = os.path.join(self.out, f"build-{attempt}.log")
            start = time.monotonic()
            with open(log, "wb") as out:
                code = subprocess.run(["swift", "build", "--build-tests", "--scratch-path", scratch], cwd=self.copy, stdout=out, stderr=subprocess.STDOUT).returncode
            took = round(time.monotonic() - start, 2)
            text = ANSI.sub("", open(log, errors="replace").read())
            if code == 0:
                self.rounds.append({"seconds": took, "errors": 0})
                self.save()
                return True
            dropped, lost = self.blame(text)
            took_check = 0
            if dropped:
                self.timed("rewrite", self.rewrite)
                more, took_check, passes = self.check(text)
                dropped += more
            self.rounds.append({"seconds": took, "check": took_check, "errors": len(dropped) + len(lost), "dropped": dropped[:400], "lost": lost[:20]})
            say(f"build {attempt}: {took}s, check {took_check}s, {len(dropped)} edits rejected, {len(lost)} errors not ours")
            for key in dropped[:12]:
                say("   ", *key)
            for key in lost[:12]:
                say("    not ours:", key)
            if not dropped:
                say(text[-3000:])
                self.save()
                return False
        return False

    def relative(self, path):
        """A path of the copy, however a tool spells the folder; macOS has two names for `/tmp`."""
        real = os.path.realpath(self.copy)
        for root in (real, self.copy, real.removeprefix("/private")):
            if path.startswith(root + "/"):
                return os.path.relpath(path, root)
        return None

    def check(self, text):
        """Compiles every rewritten file of the modules that failed, all at once and without output.

        SwiftPM stops at the first failing files, so on its own it would take a build for each batch
        of rejected edits. Its log has the compiler command, which works for the other files too.
        """
        start, dropped, passes = time.monotonic(), [], 0
        commands = {}
        for match in re.finditer(r"Failed frontend command:\n([^\n]+)", text):
            words = shlex.split(match[1])
            commands[words[words.index("-module-name") + 1]] = words
        rel = self.relative
        for words in commands.values():
            base, sources, at = [], [], 1
            while at < len(words):
                word = words[at]
                if word == "-primary-file":
                    at += 1
                    continue
                if word in ("-o", "-emit-dependencies-path", "-emit-const-values-path", "-emit-reference-dependencies-path", "-serialize-diagnostics-path", "-index-unit-output-path",
                            "-index-store-path", "-supplementary-output-file-map", "-output-filelist", "-index-unit-output-path-filelist", "-debug-module-path"):
                    at += 2
                    continue
                if word in ("-filelist", "-primary-filelist"):
                    if word == "-filelist" and os.path.exists(words[at + 1]):
                        sources += open(words[at + 1]).read().split("\n")[:-1]
                    at += 2
                    continue
                if word in ("-c", "-index-system-modules"):
                    at += 1
                    continue
                (sources if word.endswith(".swift") and word.startswith("/") else base).append(word)
                at += 1
            ours = [p for p in sources if self.state["files"].get(rel(p), {}).get("slots")]
            while ours and passes < 12:
                passes += 1
                share = max(1, min(8, -(-len(ours) // (os.cpu_count() or 2))))
                groups = [ours[i:i + share] for i in range(0, len(ours), share)]
                def one(group):
                    chosen = set(group)
                    files = [w for p in sources for w in (("-primary-file", p) if p in chosen else (p,))]
                    done = subprocess.run([words[0], base[0], "-emit-sil", *files, *base[1:], *[w for _ in group for w in ("-o", "/dev/null")]],
                                          cwd=self.copy, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
                    return ANSI.sub("", done.stdout.decode(errors="replace"))
                with concurrent.futures.ThreadPoolExecutor(os.cpu_count() or 2) as pool:
                    texts = list(pool.map(one, groups))
                found, lost = self.blame("\n".join(texts))
                dropped += found
                if not found:
                    if lost:
                        say("    check:", lost[:3])
                    break
                self.timed("rewrite", self.rewrite)
                again = {f[0] for f in found}
                ours = [p for p in ours if rel(p) in again]
        return dropped, round(time.monotonic() - start, 2), passes

    def blame(self, text):
        """The edits that compiler errors point into, innermost first."""
        dropped, lost, seen = [], [], set()
        for match in re.finditer(r"^(/[^\n:]+\.swift):(\d+):(\d+): (?:fatal )?error: ([^\n]*)", text, re.M):
            path, line, column, message = match[1], int(match[2]), int(match[3]), match[4]
            if (path, line, column) in seen:
                continue
            seen.add((path, line, column))
            rel = self.relative(path)
            entry = self.state["files"].get(rel)
            if not entry:
                lost.append(f"{path}:{line}:{column}: {message}")
                continue
            data = open(path, "rb").read()
            starts = [0] + [i + 1 for i, b in enumerate(data) if b == 10]
            at = starts[line - 1] + column - 1
            inside = [(end - start, key) for key, (start, end) in zip(entry["groups"], entry["places"]) if start <= at <= end]
            skip = self.state["skip"].setdefault(rel, [])
            key = next((k for _, k in sorted(inside) if k not in skip), None)
            if key is None:
                lost.append(f"{rel}:{line}:{column}: {message}")
                continue
            skip.append(key)
            dropped.append([rel, line, column, key, message[:160]])
        return dropped, lost


def put(path, text):
    """Writes a file only when it changes, so that nothing is rebuilt for it."""
    os.makedirs(os.path.dirname(path), exist_ok=True)
    if os.path.exists(path) and open(path, errors="replace").read() == text:
        return
    open(path, "w").write(text)


def prepare(project):
    project.timed("copy", project.mirror)
    project.timed("describe", project.describe)
    changed = project.timed("rewrite", project.rewrite)
    project.timed("scaffold", project.scaffold)
    if project.options.get("rewrite-only"):
        project.save()
        say(json.dumps(project.times))
        return False
    ok = project.timed("build", project.build)
    say(json.dumps({"mode": project.mode, "changed": changed, "slots": project.state["next"], "times": project.times, "rounds": [{k: r.get(k, 0) for k in ("seconds", "check", "errors")} for r in project.rounds], "ok": ok}))
    return ok


# Hits

def read_hits(folder):
    """Yields (process, test name or None, offsets hit)."""
    for name in sorted(os.listdir(folder)):
        if not name.endswith(".hits"):
            continue
        path = os.path.join(folder, name)
        names = {}
        for line in open(path[:-5] + ".names", errors="replace") if os.path.exists(path[:-5] + ".names") else []:
            number, _, test = line.rstrip("\n").partition("\t")
            if number.isdigit():
                names[int(number)] = test
        with open(path, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
            slots = int.from_bytes(data[4:8], "little")
            for test in [0, *sorted(names)]:
                run = data[64 + test * slots:64 + (test + 1) * slots]
                if run.count(0) != len(run):
                    yield name, names.get(test), [m.start() for m in re.finditer(rb"[^\0]", run)]


def options_of(words):
    options, at = {}, 0
    while at < len(words):
        word = words[at]
        if word in ("--no-parallel", "--build-only", "--rewrite-only", "--control"):
            options[word[2:]] = True
            at += 1
            continue
        value = words[at + 1]
        if word == "--files":
            options.setdefault("files", []).append(value)
        elif word == "--operators":
            options["operators"] = value.split(",")
        else:
            options[word[2:]] = value
        at += 2
    return options


def coverage(project):
    ok = prepare(project)
    if not ok or project.options.get("build-only"):
        return 0 if ok else 1
    hits = os.path.join(project.out, "hits")
    shutil.rmtree(hits, ignore_errors=True)
    os.makedirs(hits)
    cmd = ["swift", "test", "--skip-build", "--scratch-path", os.path.join(project.copy, ".build")]
    if project.options.get("no-parallel"):
        cmd.append("--no-parallel")
    start = time.monotonic()
    with open(os.path.join(project.out, "test.log"), "wb") as out:
        code = subprocess.run(cmd, cwd=project.copy, env={**os.environ, "SUPERCOV_OUT": hits}, stdout=out, stderr=subprocess.STDOUT).returncode
    project.times["test"] = round(time.monotonic() - start, 2)
    report = project.timed("report", lambda: summarize(project, hits))
    report["exit"] = code
    report["times"] = project.times
    json.dump(report, open(os.path.join(project.out, "summary.json"), "w"), indent=1)
    say(json.dumps(report))
    return 0


def summarize(project, hits):
    """Lines, statements, branches and conditions from the hits, in total and by test."""
    union, tests, loose, processes = set(), {}, 0, set()
    ambient = set()
    for process, test, found in read_hits(hits):
        processes.add(process)
        union.update(found)
        if test is None:
            ambient.update(found)
        else:
            tests.setdefault(test, set()).update(found)
    credited = set().union(*tests.values()) if tests else set()
    lcov, totals = [], {}
    def count(kind, hit):
        pair = totals.setdefault(kind, [0, 0])
        pair[1] += 1
        pair[0] += bool(hit)
    details = {}
    for path, entry in sorted(project.state["files"].items()):
        base = entry["base"]
        local = {h - base for h in union if base <= h < base + entry["slots"]}
        lines, records = {}, []
        probes = []
        for record in entry["records"]:
            kind, a, b, c, d, *rest = record.split(" ")
            records.append((kind, int(a), int(b), int(c), int(d), rest))
        details[path] = lines_of(records, local, lines, count)
        lcov.append(f"SF:{path}")
        lcov += [f"DA:{n},{int(v)}" for n, v in sorted(lines.items())]
        lcov.append("end_of_record")
        for n, v in lines.items():
            count("lines", v)
    open(os.path.join(project.out, "supercov.lcov"), "w").write("\n".join(lcov) + "\n")
    json.dump({t: len(h) for t, h in tests.items()}, open(os.path.join(project.out, "tests.json"), "w"), indent=0)
    return {"totals": totals, "tests": len(tests), "processes": len(processes), "hit": len(union), "only-outside-tests": len(union - credited), "outside-tests": len(ambient)}


def lines_of(records, local, lines, count):
    """Paints statements over the lines they are on: what is inside wins over what is around it."""
    def known(slots, span):
        if slots == "?":
            return None
        if slots == "*":
            # Any probe inside: the records inside tell which those are.
            a, b, c, d = span
            inside = [r for r in records if (r[1], r[2]) >= (a, b) and (r[3], r[4]) <= (c, d) and r[5][0] not in ("*", "?")]
            numbers = set()
            for r in inside:
                numbers.update(int(n) for n in re.findall(r"\d+", r[5][1] if r[0] == "B" else r[5][0]))
            return bool(numbers & local) if numbers else None
        return any(int(n) in local for n in slots.split(","))
    painted = []
    for kind, a, b, c, d, rest in records:
        span = (a, b, c, d)
        if kind in "SR":
            hit = known(rest[0], span)
            painted.append((span, kind, hit))
            if kind == "S":
                count("statements", hit)
        elif kind == "B":
            hit = known(rest[1], span)
            if hit is not None:
                count("branches", hit)
            else:
                count("branches-unknown", False)
        elif kind == "D":
            for sides in re.findall(r"([\d,]+)/([\d,]+)", rest[0]):
                for side in sides:
                    count("conditions", known(side, span))
        elif kind == "N":
            count("functions", known(rest[0], span))
    painted.sort(key=lambda p: (p[0][0], p[0][1], -p[0][2], -p[0][3]))
    owner = {}
    for span, kind, hit in painted:
        if hit is None:
            continue
        for line in range(span[0], span[2] + 1):
            starts = line == span[0]
            # A statement that starts on a line shares it; one that spans it gives way to what is inside.
            if line in owner and starts and owner[line][1] and owner[line][2] != span:
                lines[line] = lines[line] or hit
                owner[line] = (span, True, span)
            else:
                lines[line] = hit
                owner[line] = (span, starts, span)
    return None


def main():
    if len(sys.argv) < 4:
        sys.exit(__doc__)
    mode, package, out, *words = sys.argv[1:]
    project = Project(package, out, mode, options_of(words))
    if mode == "coverage":
        sys.exit(coverage(project))
    import mutate
    sys.exit(mutate.run(project, prepare))


if __name__ == "__main__":
    main()
