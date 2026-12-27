"""What a package of a repository with many installed packages costs to copy.
prof.py <work dir> <binary> <rounds>: where its threads spend their time, by perf."""
import glob, json, os, re, statistics, subprocess, sys, time

work, binary, rounds = os.path.realpath(sys.argv[1]), sys.argv[2], int(sys.argv[3])
N = int(os.environ.get("PACKAGES", "1500"))


def write(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as file:
        file.write(text)


def link(path, to):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    os.symlink(to, path)


def manifest(name, **more):
    return json.dumps({"name": name, "version": "1.0.0", "main": "index.js", **more})


def own(root):
    write(f"{root}/packages/own/package.json", json.dumps({
        "name": "own", "version": "1.0.0", "main": "src/index.js", "scripts": {"test": "node --test"},
        "dependencies": {f"p{i}": "1.0.0" for i in range(20)}, "devDependencies": {"user0": "1.0.0", "helper": "1.0.0"}}))
    for i in range(20):
        write(f"{root}/packages/own/src/part{i}.js", f"exports.part{i} = (a) => a > {i} ? a : {i};\n")
    write(f"{root}/packages/own/src/index.js", "".join(f"Object.assign(exports, require('./part{i}.js'));\n" for i in range(20)))
    write(f"{root}/packages/own/tests/own.test.js",
          "const test = require('node:test'); const assert = require('node:assert');\n"
          "const own = require('../src/index.js');\n"
          "test('parts', () => { assert.equal(own.part3(9), 9); });\n")
    for i in range(30):
        name = "helper" if i == 0 else f"other{i}"
        write(f"{root}/packages/{name}/package.json", manifest(name, private=True, dependencies={"own": "*"} if i < 6 else {}))
        write(f"{root}/packages/{name}/index.js", "module.exports = 1;\n")


def hoisted(root, users):
    write(f"{root}/package.json", json.dumps({"name": "root", "private": True, "workspaces": ["packages/*"]}))
    own(root)
    for i in range(N):
        write(f"{root}/node_modules/p{i}/package.json",
              manifest(f"p{i}", dependencies={f"p{(i * 7 + k) % N}": "1" for k in range(1, 4)}))
        write(f"{root}/node_modules/p{i}/index.js", "module.exports = 1;\n")
    for i in range(users):
        write(f"{root}/node_modules/user{i}/package.json", manifest(f"user{i}", peerDependencies={"own": "1"}))
        for k in range(40):
            write(f"{root}/node_modules/user{i}/lib/part{k}.js", "module.exports = 1;\n")
    for name in os.listdir(f"{root}/packages"):
        link(f"{root}/node_modules/{name}", f"../packages/{name}")
    for i in range(60):
        link(f"{root}/node_modules/.bin/p{i}", f"../p{i}/index.js")
    write(f"{root}/node_modules/.package-lock.json", "{}")


def pnpm(root, users):
    write(f"{root}/package.json", json.dumps({"name": "root", "private": True}))
    write(f"{root}/pnpm-workspace.yaml", "packages:\n  - packages/*\n")
    own(root)
    store = f"{root}/node_modules/.pnpm"
    for i in range(N):
        entry = f"{store}/p{i}@1.0.0/node_modules"
        write(f"{entry}/p{i}/package.json", manifest(f"p{i}"))
        write(f"{entry}/p{i}/index.js", "module.exports = 1;\n")
        for k in range(1, 4):
            to = (i * 7 + k) % N
            if to != i and not os.path.lexists(f"{entry}/p{to}"):
                link(f"{entry}/p{to}", f"../../p{to}@1.0.0/node_modules/p{to}")
        link(f"{store}/node_modules/p{i}", f"../p{i}@1.0.0/node_modules/p{i}")
    for i in range(users):
        entry = f"{store}/user{i}@1.0.0_own@packages+own/node_modules"
        write(f"{entry}/user{i}/package.json", manifest(f"user{i}", peerDependencies={"own": "1"}))
        for k in range(40):
            write(f"{entry}/user{i}/lib/part{k}.js", "module.exports = 1;\n")
        link(f"{entry}/own", "../../../../packages/own")
    modules = f"{root}/packages/own/node_modules"
    for i in range(20):
        link(f"{modules}/p{i}", f"../../../node_modules/.pnpm/p{i}@1.0.0/node_modules/p{i}")
    if users:
        link(f"{modules}/user0", "../../../node_modules/.pnpm/user0@1.0.0_own@packages+own/node_modules/user0")
    link(f"{modules}/helper", "../../helper")
    link(f"{root}/packages/helper/node_modules/own", "../../own")
    lock = "lockfileVersion: '9.0'\n\nimporters:\n  .: {}\n  packages/helper:\n    dependencies:\n      own:\n        version: link:../own\n\npackages:\n"
    lock += "".join(f"\n  p{i}@1.0.0:\n    resolution: {{}}\n" for i in range(N)) + "\nsnapshots:\n"
    lock += "".join(f"\n  user{i}@1.0.0(own@packages+own):\n    dependencies:\n      own: link:packages/own\n" for i in range(users))
    write(f"{store}/lock.yaml", lock)
    write(f"{root}/node_modules/.modules.yaml", "{}")


def alone(root, users):
    write(f"{root}/package.json", json.dumps({
        "name": "own", "version": "1.0.0", "main": "src/index.js", "scripts": {"test": "node --test"},
        "dependencies": {f"p{i}": "1.0.0" for i in range(20)}}))
    for i in range(20):
        write(f"{root}/src/part{i}.js", f"exports.part{i} = (a) => a > {i} ? a : {i};\n")
    write(f"{root}/src/index.js", "".join(f"Object.assign(exports, require('./part{i}.js'));\n" for i in range(20)))
    write(f"{root}/tests/own.test.js",
          "const test = require('node:test'); const assert = require('node:assert');\n"
          "const own = require('../src/index.js');\n"
          "test('parts', () => { assert.equal(own.part3(9), 9); });\n")
    for i in range(N):
        scope = "@scope/" if i % 5 == 0 else ""
        write(f"{root}/node_modules/{scope}p{i}/package.json", manifest(f"{scope}p{i}"))
        write(f"{root}/node_modules/{scope}p{i}/index.js", "module.exports = 1;\n")
    for i in range(150):
        link(f"{root}/node_modules/.bin/p{i}", f"../{'@scope/' if i % 5 == 0 else ''}p{i}/index.js")
    write(f"{root}/node_modules/.package-lock.json", "{}")



from collections import defaultdict

SHORT = re.compile(r"<[^<>]*>")


def named(function):
    function = re.sub(r"::h[0-9a-f]{16}$", "", function)
    function = re.sub(r"\+0x[0-9a-f]+$", "", function)
    while True:
        shorter = SHORT.sub("", function)
        if shorter == function:
            return function[-90:]
        function = shorter


def look(data, runs):
    text = subprocess.run(["perf", "script", "--no-inline", "-i", data, "--comm-filter-none"], capture_output=True, text=True).stdout
    if not text:
        text = subprocess.run(["perf", "script", "--no-inline", "-i", data, "-F", "comm,pid,tid,time,event,ip,sym"], capture_output=True, text=True).stdout
    threads, ours = defaultdict(list), set()
    for block in text.split("\n\n"):
        lines = [line for line in block.split("\n") if line.strip()]
        if len(lines) < 2:
            continue
        head = re.match(r"\s*(.+?)\s+(\d+)/(\d+)\s+([\d.]+):", lines[0])
        if not head:
            continue
        if head.group(1).startswith("supercov"):
            ours.add(head.group(2))
        stack = [named(line.split(None, 1)[1].rsplit(" (", 1)[0]) for line in lines[1:] if len(line.split(None, 1)) == 2]
        threads[(head.group(2), head.group(3))].append((float(head.group(4)), stack))
    threads = {key: samples for key, samples in threads.items() if key[0] in ours}
    # Threads of the same work in each run are one.
    groups = defaultdict(list)
    for (process, thread), samples in threads.items():
        everything = {name for _, stack in samples for name in stack}
        kind = ("main" if process == thread else
                "dependencies" if any("link_dependencies" in name or "Dependents::of" in name for name in everything) else
                "copy" if any("prepare_timed_workspace" in name for name in everything) else "others")
        groups[kind].append((process, samples))
    starts = {}
    for (process, _), samples in threads.items():
        first = min(at for at, _ in samples)
        starts[process] = min(starts.get(process, first), first)
    for kind in ("main", "dependencies", "copy", "others"):
        inclusive, self_ = defaultdict(int), defaultdict(int)
        spans = []
        total = 0
        for process, samples in groups.get(kind, []):
            total += len(samples)
            if kind == "dependencies":
                spans.append((min(at for at, _ in samples) - starts[process], max(at for at, _ in samples) - starts[process]))
            for _, stack in samples:
                self_[stack[0]] += 1
                for name in set(stack):
                    inclusive[name] += 1
        each = 1000 / FREQUENCY / runs
        print(f"  -- {kind}: {len(groups.get(kind, []))} threads, {total * each:.2f} ms a run" + (
            f"; from {statistics.median(a for a, _ in spans) * 1000:.1f} to {statistics.median(b for _, b in spans) * 1000:.1f} ms after the first sample" if spans else ""))
        for name, count in sorted(inclusive.items(), key=lambda item: -item[1])[:110 if kind in ("dependencies", "main") else 40]:
            print(f"     {count * each:7.2f} {self_[name] * each:7.2f}  {name}")


FREQUENCY = 15000
for layout, make, users in [("alone", alone, 0), ("hoisted", hoisted, 0), ("pnpm", pnpm, 3)]:
    root = f"{work}/{layout}{users}"
    make(root, users)
    subprocess.run("git init -q && printf 'node_modules\\n.supercov\\n' > .gitignore && git add -A && "
                   "git -c user.name=x -c user.email=x@example.invalid commit -qm x", shell=True, cwd=root, check=True)
    package = root if layout == "alone" else f"{root}/packages/own"
    os.sync()
    for _ in range(3):
        subprocess.run([binary, "node", "--test"], cwd=package, capture_output=True, check=True)
    said = subprocess.run([binary, "node", "--test"], cwd=package, capture_output=True, text=True, env={**os.environ, "SUPERCOV_PHASE_TIMING": "1"}).stderr
    print(f"== {layout}{users}: " + " ".join(re.findall(r"timings (.*?)$", said, re.M)))
    script = f"{work}/loop.sh"
    write(script, f"for i in $(seq {rounds}); do {binary} node --test > /dev/null 2>&1; done\n")
    data = f"{work}/{layout}{users}.data"
    done = subprocess.run(["perf", "record", "-q", "-F", str(FREQUENCY), "-g", "-o", data, "bash", script], cwd=package, capture_output=True, text=True)
    print("   ", done.stderr[-300:].strip())
    look(data, rounds)
