#!/usr/bin/env python3
"""The prototype, end to end, on one project.

  proto.py <project> <out> coverage     rewrite, compile, run the project's own `dotnet test`, merge the evidence
  proto.py <project> <out> mutate       every mutant in one build, switched at run time
"""
import itertools
import json
import os
import queue
import random
import re
import shutil
import subprocess
import sys
import threading
import time
from collections import Counter, defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
PROJECTS = json.loads((HERE / "projects.json").read_text())
os.environ.update(DOTNET_CLI_TELEMETRY_OPTOUT="1", DOTNET_NOLOGO="1", DOTNET_SKIP_FIRST_TIME_EXPERIENCE="1")


class Prototype:
    def __init__(self, name, out, work):
        self.name, self.project = name, PROJECTS[name]
        self.out, self.work = Path(out).resolve(), Path(work).resolve()
        self.tools = self.work / "supercov-tools"
        self.at = self.work / "supercov"
        self.capture = self.work / "supercov-capture"
        self.logs = self.out / "logs"
        self.logs.mkdir(parents=True, exist_ok=True)
        self.work.mkdir(parents=True, exist_ok=True)
        self.times = []
        self.isolate = ""
        self.properties = ""

    def run(self, label, command, cwd=None, env=None, limit=1800, check=True):
        started = time.monotonic()
        log = self.logs / f"{label}.log"
        with log.open("w") as stream:
            stream.write(f"$ {command}\n")
            stream.flush()
            try:
                code = subprocess.run(["bash", "-c", command], cwd=cwd or self.at, stdout=stream, stderr=subprocess.STDOUT, timeout=limit, env={**os.environ, **(env or {})}).returncode
            except subprocess.TimeoutExpired:
                code = "timeout"
        seconds = round(time.monotonic() - started, 2)
        self.note(label, seconds, exit=code)
        if code != 0:
            print("\n".join(log.read_text(errors="replace").splitlines()[-40:]), flush=True)
            if check:
                raise SystemExit(f"{label} failed")
        return code

    def note(self, label, seconds, **more):
        row = {"project": self.name, "label": label, "seconds": seconds, **more}
        self.times.append(row)
        with (self.out / "times.jsonl").open("a") as stream:
            stream.write(json.dumps(row) + "\n")
        print(f"{label}: {seconds}s {more}", flush=True)

    # ---- set up: not part of what a user waits for

    def prepare(self):
        """The prototype's own pieces, compiled once; a release would ship them."""
        if not self.at.exists():
            self.run("clone", f"git clone -q {self.project['repo']} {self.at} && git -C {self.at} checkout -q {self.project['sha']}", self.work)
        version = subprocess.run(["dotnet", "--version"], cwd=self.at, capture_output=True, text=True).stdout.strip()
        listed = subprocess.run(["dotnet", "--list-sdks"], capture_output=True, text=True).stdout.splitlines()
        sdk = next(Path(line.split(" [")[1].rstrip("]")) / version for line in listed if line.startswith(version + " "))
        self.sdk = sdk
        roslyn = sdk / "Roslyn" / "bincore"
        print(f"SDK {sdk}", flush=True)
        self.tools.mkdir(parents=True, exist_ok=True)
        sources = self.work / "supercov-sources"
        shutil.copytree(HERE, sources, dirs_exist_ok=True)
        self.run("tools-runtime", f"dotnet build -c Release {sources}/runtime/Supercov.Runtime.csproj -o {self.tools}", self.work)
        # Compiled ahead of time, as a release would ship it.
        self.run("tools-helper", f"dotnet publish -c Release -r linux-x64 --no-self-contained -p:PublishReadyToRun=true {sources}/helper/helper.csproj -p:Roslyn={roslyn} -o {self.tools}/helper", self.work)
        self.run("tools-worker", f"dotnet build -c Release {sources}/worker/worker.csproj -o {self.tools}/worker", self.work)
        for file in ("Xunit2.cs", "Xunit3.cs"):
            shutil.copy(sources / "hook" / file, self.tools)
        shutil.copy(sources / "supercov.targets", self.tools)
        shutil.copy(sources / "ask.sh", self.tools)

    @property
    def build_command(self):
        test = self.at / self.project["test"]
        return (f"dotnet build {self.project['test']} -f {self.project['framework']} {self.properties} -p:CustomAfterMicrosoftCommonTargets={self.tools}/supercov.targets "
                f"-p:SupercovOut={self.capture} -p:SupercovTools={self.tools} -p:SupercovTests={test}")

    def build(self, label="build"):
        self.capture.mkdir(parents=True, exist_ok=True)
        self.run(label, self.build_command)
        source, test = Path(self.project["source"]).stem, Path(self.project["test"]).stem
        captured = [f for f in self.capture.glob(f"{source}.*.rsp") if re.fullmatch(r"net[a-z]*[0-9.]+", f.name[len(source) + 1:-len(".rsp")])]
        self.tests = Path((self.capture / f"{test}.{self.project['framework']}.target").read_text().splitlines()[0])
        # A library built for several frameworks: the tests load the one that was copied next to them.
        for file in captured:
            facts = file.with_suffix(".target").read_text().splitlines()
            self.assembly = facts[2]
            self.library = self.tests.parent / f"{self.assembly}.dll"
            if len(captured) == 1 or self.library.read_bytes() == Path(facts[0]).read_bytes():
                self.source = str(file)[:-len(".rsp")]
                break
        print(f"code under test: {self.source}, {[f.name for f in captured]}", flush=True)
        self.kept = self.out / "original"
        self.kept.mkdir(exist_ok=True)
        for suffix in (".dll", ".pdb"):
            if self.library.with_suffix(suffix).exists():
                shutil.copy(self.library.with_suffix(suffix), self.kept)

    def helper(self, mode, label=None):
        output = self.out / mode
        self.run(label or f"helper-{mode}", f"dotnet exec {self.tools}/helper/supercov-csharp.dll {mode} {self.source} {self.tools}/Supercov.Runtime.dll {output}")
        for suffix in (".dll", ".pdb"):
            if (output / f"{self.assembly}{suffix}").exists():
                shutil.copy(output / f"{self.assembly}{suffix}", self.library.with_suffix(suffix))
        return json.loads((output / "map.json").read_text())

    def test_command(self):
        if self.project.get("direct"):
            return self.project["direct"]
        target = f"--project {self.project['test']}" if self.project["platform"] == "mtp" else self.project["test"]
        return f"dotnet test {target} -f {self.project['framework']} --no-build"

    # ---- coverage

    def coverage(self, label="coverage"):
        map_ = json.loads((self.out / "coverage" / "map.json").read_text())
        evidence = self.out / "evidence" / label
        shutil.rmtree(evidence, ignore_errors=True)
        env = {"SUPERCOV_EVIDENCE": str(evidence), "SUPERCOV_PROBES": str(map_["map"]["next"])}
        self.run(f"tests-{label}", self.test_command(), env=env, check=False)
        started = time.monotonic()
        summary = merge(map_, evidence)
        self.note(f"merge-{label}", round(time.monotonic() - started, 2))
        (self.out / f"summary-{label}.json").write_text(json.dumps(summary))
        print(json.dumps(summary["totals"], indent=1), flush=True)
        return summary

    # ---- the other way: rewriting from Rust, then the project's own compiler

    def places(self, files):
        """Statements, conditions and the sides of && and ||, as the Rust parser and as the compiler see them."""
        self.run("roslyn-places", f"dotnet exec {self.tools}/helper/supercov-csharp.dll places {self.source} {self.out}/sources.txt {self.out}/places-roslyn.txt")
        seen = []
        for who in ("rust", "roslyn"):
            by = defaultdict(set)
            for line in (self.out / f"places-{who}.txt").read_text().splitlines():
                file, kind, start, end = line.split()
                by[kind].add((int(file), int(start), int(end)))
            seen.append(by)
        texts = [Path(f).read_bytes() for f in files]
        # The Rust parser reads both sides of an #if, the compiler one.
        plain = {i for i, t in enumerate(texts) if b"#if" not in t}
        print(f"places in {len(plain)} files without #if ({len(texts) - len(plain)} files have one)", flush=True)
        for kind in sorted(seen[1]):
            rust, roslyn = ({p for p in s[kind] if p[0] in plain} for s in seen)
            print(f"  {kind}: compiler {len(roslyn)}, both {len(rust & roslyn)}, only compiler {len(roslyn - rust)}, only Rust parser {len(rust - roslyn)}", flush=True)
            for label, some in (("only compiler", roslyn - rust), ("only Rust", rust - roslyn)):
                for file, start, end in sorted(some)[:4]:
                    print(f"    {label}: {Path(files[file]).name} {texts[file][start:end].decode(errors='replace')[:110]!r}", flush=True)

    def rust(self):
        """What a Rust rewriter would have to work with: its parser on the same files, and one more compile by csc."""
        crate = self.work / "supercov-sources" / "parse"
        self.run("tools-parse", f"cargo build -q --release --manifest-path {crate}/Cargo.toml", self.work)
        map_ = json.loads((self.out / "coverage" / "map.json").read_text())
        listed = self.out / "sources.txt"
        listed.write_text("\n".join(map_["files"]))
        self.run("rust-parse", f"{crate}/target/release/csharp-parse {self.out}/places-rust.txt < {listed}")
        print((self.logs / "rust-parse.log").read_text(), flush=True)
        self.places(map_["files"])
        # The Roslyn helper doing the same work ten times over in one process: a helper that stays running.
        self.run("helper-repeat", f"SUPERCOV_REPEAT=10 dotnet exec {self.tools}/helper/supercov-csharp.dll coverage {self.source} {self.tools}/Supercov.Runtime.dll {self.out}/repeat")
        print((self.logs / "helper-repeat.log").read_text(), flush=True)
        # The same compile through the SDK's compiler: on its own, and through the build server once it is warm.
        directory = Path(self.source + ".target").read_text().splitlines()[1]
        arguments = [a for a in Path(self.source + ".rsp").read_text().splitlines() if a and not re.match(r"[-/](out|refout|pdb|generatedfilesout|noconfig|errorlog)", a)]
        response = self.out / "csc.rsp"
        response.write_text("\n".join(f'"{a}"' if " " in a and '"' not in a else a for a in arguments) + f"\n/out:{self.out}/csc/{self.assembly}.dll\n")
        (self.out / "csc").mkdir(exist_ok=True)
        csc = f"dotnet exec {self.sdk}/Roslyn/bincore/csc.dll /noconfig"
        self.run("csc-alone", f"{csc} @{response}", directory, check=False)
        for mark in ("cold", "r1", "r2", "r3"):
            self.run(f"csc-server-{mark}", f"{csc} /shared @{response}", directory, check=False)

    # ---- mutation

    def worker(self):
        deps = self.tests.with_suffix(".deps.json")
        config = self.tests.with_suffix(".runtimeconfig.json")
        for file in (self.tools / "worker").glob("supercov-worker.*"):
            if not (self.tests.parent / file.name).exists():
                shutil.copy(file, self.tests.parent)
        env = {**os.environ, "SUPERCOV_PROBES": str(self.map["map"]["next"]), "DOTNET_TieredPGO": "0", "DOTNET_gcServer": "0", "DOTNET_GCHeapHardLimit": hex(1 << 31), "SUPERCOV_ISOLATE": self.isolate}
        return Worker(["dotnet", "exec", "--depsfile", str(deps), "--runtimeconfig", str(config), str(self.tests.parent / "supercov-worker.dll"), str(self.tests), self.assembly], self.tests.parent, env, self.logs)

    def mutate(self, workers=None, label="mutate", grow=True):
        workers = workers or os.cpu_count()
        whole = time.monotonic()
        self.map = json.loads((self.out / "mutate" / "map.json").read_text())
        mutants = {m[0]: m for m in self.map["map"]["mutants"]}
        built = [k for k, m in mutants.items() if m[10] == "built"]
        # One part of several, each on a machine of its own.
        part, parts = map(int, os.environ.get("SHARD", "0/1").split("/"))
        built = [k for k in built if k % parts == part]

        started = time.monotonic()
        cases_file = self.out / f"cases-{label}.json"
        recorder = self.worker()
        record = recorder.ask({"do": "record", "cases": str(cases_file), "parallel": False}, 900)
        recorder.stop()
        if "rows" not in record:
            raise SystemExit(f"record failed: {record}")
        cases = json.loads(cases_file.read_text())
        self.note(f"record-{label}", round(time.monotonic() - started, 2), cases=len(cases), listed=round(record["listed"], 2), failures=len(record["failures"]))
        for f in record["failures"][:12]:
            print("  fails without a mutant:", f["type"], f["name"], f["why"][:300], flush=True)
        known = [f"{f['type']}|{f['method']}|{f['name']}" for f in record["failures"]]

        # Which cases reach which mutants, and how long each case takes.
        by_name, by_method = defaultdict(list), defaultdict(list)
        for index, (_, type_, method, display) in enumerate(cases):
            by_name[type_, method, display].append(index)
            by_method[type_, method].append(index)
        reach, seconds, turns, groups = defaultdict(set), [0.0] * len(cases), [0] * len(cases), defaultdict(set)
        outside = set()
        for row in record["rows"]:
            if row["kind"] != "test":
                continue
            owners = by_name.get((row["type"], row["method"], row["name"])) or by_method.get((row["type"], row["method"]), [])
            groups[row["group"]].update(owners)
            for index in owners:
                seconds[index] += row["seconds"]
                turns[index] = max(turns[index], row["turns"])
                for k in row["ids"]:
                    reach[k].add(index)
        for row in record["rows"]:
            if row["kind"] == "group":
                for k in row["ids"]:
                    reach[k].update(groups[row["group"]])
            elif row["kind"] == "outside":
                outside.update(row["ids"])
        everything = set(range(len(cases)))
        for k in outside:
            reach[k] = everything

        results, lock, started_as, broken = {}, threading.Lock(), Counter(), set()
        jobs = queue.Queue()
        # In random order, so that a run stopped by the limit is still a fair sample.
        limit_all = float(os.environ.get("MUTANT_LIMIT", "2400"))
        for k in random.Random(1).sample(built, len(built)):
            if reach.get(k):
                jobs.put(k)
            else:
                results[k] = {"status": "NoCoverage"}
        waiting = jobs.qsize()
        killers = defaultdict(list)
        started = time.monotonic()

        def work():
            process = None
            while time.monotonic() - started < limit_all:
                try:
                    k = jobs.get_nowait()
                except queue.Empty:
                    break
                # Tests that killed a mutant nearby come first, then the quickest.
                file, line = mutants[k][1:3]
                with lock:
                    near = [i for _, i in sorted((abs(at - line), i) for at, i in killers[file])][:12]
                first = [i for i in dict.fromkeys(near) if i in reach[k]][:3]
                chosen = first + sorted(reach[k] - set(first), key=lambda i: seconds[i])
                ask = {"do": "run", "mutant": k, "cases": chosen, "turns": 100 * max(turns[i] for i in chosen) + 1_000_000, "known": known + sorted(broken if len(chosen) == len(cases) else ()),
                       "fresh": bool(mutants[k][9]) or k in outside or os.environ.get("SUPERCOV_WARM") == "0"}
                # The worker limits each test; this is for what hangs outside them.
                limit = 12 * sum(seconds[i] for i in chosen) + 60
                began, lost = time.monotonic(), []
                for attempt in range(6):
                    if process is None:
                        process, used = self.worker(), False
                        ready = process.ask({"do": "cases", "file": str(cases_file), "seconds": seconds}, 60)
                        with lock:
                            started_as[f"twice {ready.get('twice')}, {ready.get('own')} libraries of its own"] += 1
                    answer = process.ask(ask, limit)
                    if "mutant" not in answer:
                        process.stop()
                        process = None
                        lost.append({"hang": bool(answer.get("timeout")), "stage": answer.get("stage"), "test": answer.get("test"), "used": used})
                        # Something an earlier mutant left behind can hang or end a process too: a new one decides.
                        if used:
                            ask["fresh"] = True
                            continue
                        break
                    used = True
                    if answer["memory"] > 1.5e9:
                        process.stop()
                        process = None
                    if answer.get("confirmed") not in ("no", "without"):
                        break
                    # A test that fails in this order without any mutant fails for every mutant that needs all tests.
                    if answer["confirmed"] == "without" and len(chosen) == len(cases):
                        with lock:
                            broken.add(answer["killer"])
                    ask["known"] = [*{*ask["known"], answer["killer"], *(broken if len(chosen) == len(cases) else ())}]
                answer["status"] = ("Timeout" if answer.get("timeout") or answer.get("spent") else "Crash" if "mutant" not in answer else "Killed" if answer["killer"] or answer["error"] else "Survived")
                answer.update(candidates=len(chosen), took=round(time.monotonic() - began, 3), **({"lost": lost} if lost else {}))
                with lock:
                    results[k] = answer
                    if answer.get("killer") and answer["status"] == "Killed":
                        owner = by_name.get(tuple(answer["killer"].split("|", 2))) or by_method.get(tuple(answer["killer"].split("|", 2)[:2]), [])
                        killers[file].extend((line, i) for i in owner[:1])
            if process is not None:
                process.stop()

        threads, most, idle, before = [], workers, 0, processor()
        for _ in range(workers):
            threads.append(threading.Thread(target=work))
            threads[-1].start()
        while any(t.is_alive() for t in threads):
            next(t for t in threads if t.is_alive()).join(2)
            # Tests that wait for a timer leave the machine idle: one more worker for as long as a core is free.
            now = processor()
            free = os.cpu_count() * (now[0] - before[0]) / max(now[1] - before[1], 1)
            before = now
            idle = idle + 1 if free > 1.2 else 0
            alive = sum(t.is_alive() for t in threads)
            if idle >= 2 and grow and alive < 4 * workers and jobs.qsize() > alive:
                threads.append(threading.Thread(target=work))
                threads[-1].start()
                most, idle = max(most, alive + 1), 1
        self.note(f"mutants-{label}", round(time.monotonic() - started, 2), workers=workers, most=most, ran=sum(r["status"] != "NoCoverage" for r in results.values()), of=waiting)
        self.note(f"all-{label}", round(time.monotonic() - whole, 2))
        counts = Counter(r["status"] for r in results.values())
        print(dict(counts), "confirmed:", dict(Counter(r.get("confirmed") for r in results.values() if r.get("killer"))), flush=True)
        for k, r in [(k, r) for k, r in results.items() if r.get("error") or r["status"] == "Crash"][:12]:
            print("  ", k, mutants[k][6:8], r["status"], (r.get("error") or r.get("stderr") or "")[:600], flush=True)
        tried = [r for r in results.values() if "took" in r]
        print("  processes started:", dict(started_as), flush=True)
        print("  fail without a mutant when all tests run, the quickest first:", sorted(broken), flush=True)
        print("  confirmed by:", dict(Counter((r.get("where"), r.get("confirmed")) for r in tried if r.get("killer"))), flush=True)
        print("  first in a warm copy, then in a fresh one:", dict(Counter((r.get("warm"), r["status"]) for r in tried if r.get("where") == "fresh")), flush=True)
        print("  processes lost:", dict(Counter(("hang" if x["hang"] else "crash", x["stage"], "used" if x["used"] else "new", r["status"]) for r in tried for x in r.get("lost", []))), flush=True)
        for (where, status), group in sorted(defaultdict(list, {key: [r for r in tried if (r.get("where"), r["status"]) == key] for key in {(r.get("where"), r["status"]) for r in tried}}).items(), key=str):
            print(f"  {status}, decided in {where}: {len(group)}, {sum(r['took'] for r in group):.0f} s of worker time, {sum(r['took'] for r in group) / len(group):.3f} s each, {sum(r['candidates'] for r in group) / len(group):.0f} tests", flush=True)
        (self.out / f"verdicts-{label}.json").write_text(json.dumps({"map": self.map, "results": results, "counts": counts, "cases": len(cases), "names": [c[1:] for c in cases], "seconds": seconds}))
        return results


def processor():
    """Idle and all processor time of the machine so far."""
    try:
        parts = [int(x) for x in Path("/proc/stat").read_text().split("\n", 1)[0].split()[1:9]]
    except OSError:
        return 0, 0
    return parts[3] + parts[4], sum(parts)


class Worker:
    numbers = itertools.count(1)

    def __init__(self, command, cwd, env, logs):
        self.log = logs / f"worker-{next(Worker.numbers)}.log"
        self.process = subprocess.Popen(command, cwd=cwd, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.log.open("w"), text=True, bufsize=1)

    def ask(self, command, limit):
        late = []
        def stop():
            late.append(True)
            self.process.kill()
        timer = threading.Timer(limit, stop)
        timer.start()
        try:
            self.process.stdin.write(json.dumps(command) + "\n")
            self.process.stdin.flush()
            line = self.process.stdout.readline()
        except BrokenPipeError:
            line = ""
        finally:
            timer.cancel()
        if line:
            return json.loads(line)
        return {"timeout": bool(late), "stderr": self.log.read_text(errors="replace")[-2000:]}

    def stop(self):
        self.process.kill()
        self.process.wait()


def merge(map_, evidence):
    """Totals, per line and per test, from the evidence of one run."""
    m = map_["map"]
    tests, hit = [], Counter()
    groups = defaultdict(set)
    for file in Path(evidence).glob("*.tsv"):
        for line in file.open():
            kind, group, type_, method, display, passed, seconds, ids = line.rstrip("\n").split("\t")
            numbers, last = [], 0
            for step in ids.split():
                last += int(step)
                numbers.append(last)
            if kind == "test":
                tests.append((group, type_, method, display, passed == "1", numbers))
            hit.update(numbers)
            if kind == "group":
                groups[group].update(numbers)
    def pair(rows):
        return [sum(1 for r in rows if hit[r[0]]), len(rows)]
    conditions = covered = decisions = outcomes = 0
    for d in m["decisions"]:
        seen = [(o, tuple(v)) for i, o, v in d["ends"] if hit[i]]
        decisions += 2
        outcomes += len({o for o, _ in seen})
        for c in range(len(d["conditions"])):
            conditions += 1
            # Masking: two runs with different outcomes in which this condition differs and no other evaluated one does.
            covered += any(a[0] != b[0] and a[1][c] >= 0 and b[1][c] >= 0 and a[1][c] != b[1][c] and all(x == y or x < 0 or y < 0 for n, (x, y) in enumerate(zip(a[1], b[1])) if n != c) for a in seen for b in seen)
    totals = {"tests": len(tests), "failed": sum(not t[4] for t in tests), "functions": pair(m["functions"]), "statements": pair(m["statements"]), "arms": pair(m["arms"]), "decision outcomes": [outcomes, decisions], "conditions (MC/DC)": [covered, conditions],
              "probes per test": round(sum(len(t[5]) for t in tests) / max(1, len(tests)), 1), "bad probes": len(m["bad"]), "counts": m["counts"]}
    return {"totals": totals, "hits": {str(k): v for k, v in hit.items()}}


if __name__ == "__main__":
    p = Prototype(sys.argv[1], sys.argv[2], os.environ.get("WORK", "work"))
    p.prepare()
    p.run("build-cold", p.build_command)
    p.build()
    if "coverage" in sys.argv[3:]:
        p.run("tests-plain", p.test_command(), check=False)
        p.helper("coverage")
        p.coverage()
    if "rust" in sys.argv[3:]:
        p.rust()
    if "mutate" in sys.argv[3:]:
        map_ = p.helper("mutate")
        print("\n".join(map_["map"]["log"][:150]), flush=True)
        print(Counter(m[10].split(" ")[0] for m in map_["map"]["mutants"]), flush=True)
        p.mutate()
        if "isolate" in sys.argv[3:]:
            # What it costs to give every copy of the tests its own set of all libraries.
            p.isolate = "all"
            p.mutate(label="isolated")
