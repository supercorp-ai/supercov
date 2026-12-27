"""What a package of a repository with many installed packages costs to copy.
cost.py <work dir> <rounds> name=binary..."""
import glob, json, os, re, statistics, subprocess, sys, time

work, rounds = os.path.realpath(sys.argv[1]), int(sys.argv[2])
binaries = [word.split("=", 1) for word in sys.argv[3:]]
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


def run(command, cwd, env=None):
    began = time.perf_counter()
    done = subprocess.run(command, cwd=cwd, env={**os.environ, **(env or {})}, capture_output=True, text=True)
    return (time.perf_counter() - began) * 1000, done


PHASES = ["initialization", "workspace", "setup", "tests", "evidence", "publication"]
TRACED = os.environ.get("TRACED", "").split()


def traced(binary, package, label):
    """What one run of the binary waits for: its longest system calls, thread by thread."""
    trace = f"{work}/trace-{label}.txt"
    began = time.time()
    subprocess.run(["strace", "-f", "-ttt", "-T", "-o", trace, binary, "node", "--test"], cwd=package,
                   env={**os.environ, "SUPERCOV_PHASE_TIMING": "1"}, capture_output=True, text=True)
    lines = open(trace, errors="replace").read().split("\n")
    first = float(lines[0].split(None, 2)[1])
    main = lines[0].split(None, 1)[0]
    rows, counts = [], {}
    for line in lines:
        match = re.match(r"(\d+)\s+([\d.]+) (.*?)(?: <([\d.]+)>)?$", line)
        if not match:
            continue
        thread, at, call, took = match.groups()
        name = re.match(r"(?:<\.\.\. )?(\w+)", call)
        if name:
            key = (thread, name.group(1))
            count = counts.setdefault(key, [0, 0.0])
            count[0] += 1
            count[1] += float(took or 0)
        if took and float(took) > 0.002:
            rows.append((float(at) - first, float(took), thread, call[:150]))
    print(f"-- {label}: main thread {main}, {len(lines)} calls, {time.time() - began:.2f} s under strace")
    for at, took, thread, call in rows[-60:]:
        print(f"   {at * 1000:8.1f} {took * 1000:7.1f} ms {'main' if thread == main else thread} {call}")
    print("   calls of the main thread: " + ", ".join(
        f"{name} {count} ({took * 1000:.1f} ms)" for (thread, name), (count, took) in
        sorted(counts.items(), key=lambda item: -item[1][1]) if thread == main)[:900])
    print("   last calls of the main thread:")
    for line in [line for line in lines if line.startswith(main)][-25:]:
        print("     " + line[:170])
for layout, make in [("alone", alone), ("hoisted", hoisted), ("pnpm", pnpm)]:
    for users in (0, 3) if layout != "alone" else (0,):
        root = f"{work}/{layout}{users}"
        make(root, users)
        subprocess.run("git init -q && printf 'node_modules\\n.supercov\\n' > .gitignore && git add -A && "
                       "git -c user.name=x -c user.email=x@example.invalid commit -qm x", shell=True, cwd=root, check=True)
        package = root if layout == "alone" else f"{root}/packages/own"
        os.sync()
        times = {name: {"wall": [], "first": [], "edit": []} | {phase: [] for phase in PHASES + ["outside"]} for name, _ in binaries}
        plain = []
        for round_ in range(rounds):
            plain.append(run(["node", "--test"], package)[0])
            order = binaries[round_ % len(binaries):] + binaries[:round_ % len(binaries)]
            for name, binary in order:
                # What one binary keeps is no use to the other.
                store = f"{package}/.supercov"
                other = f"{work}/kept-{layout}{users}-{name}"
                if os.path.isdir(other):
                    os.rename(other, store)
                kinds = ["first"] if round_ == 0 else ["edit", "wall"]
                for kind in kinds:
                    if kind == "edit":
                        with open(f"{package}/src/part1.js", "a") as file:
                            file.write(f"function added{round_}{name}() {{}}\n")
                    wall, done = run([binary, "node", "--test"], package, {"SUPERCOV_PHASE_TIMING": "1"})
                    if done.returncode:
                        print(done.stdout[-1500:], done.stderr[-1500:])
                        sys.exit(f"{layout} {users} {name} failed")
                    times[name][kind].append(wall)
                    if kind == "wall":
                        within = 0
                        said = re.search(r"timings (.*?)$", done.stderr, re.M).group(1)
                        for phase in PHASES:
                            times[name][phase].append(float(re.search(rf"{phase}=([\d.]+)ms", said).group(1)))
                            within += times[name][phase][-1]
                        times[name]["outside"].append(wall - within)
                if round_ == 0:
                    for path in glob.glob(f"{store}/workspaces*/workspace*/{layout}{users}/node_modules", include_hidden=True):
                        kind = "a link" if os.path.islink(path) else f"{len(os.listdir(path))} entries" if os.path.isdir(path) else "nothing"
                        print(f"   {name}: node_modules around the copy is {kind}")
                os.rename(store, other)
        print(f"== {layout}, {N} packages, {users} of them use the project; plain {statistics.median(plain):.0f} ms")
        for name, _ in binaries:
            medians = {key: statistics.median(value) for key, value in times[name].items() if value}
            print(f"   {name:6s} first {medians['first']:.0f} | edited {medians['edit']:.1f} | warm {medians['wall']:.1f} | "
                  + " ".join(f"{phase}={medians[phase]:.1f}" for phase in PHASES + ["outside"]))
            for key in ("wall", "outside", "publication"):
                print(f"          {key}: " + " ".join(f"{value:.0f}" for value in times[name][key]))
        for name, _ in binaries[1:]:
            paired = {kind: [a - b for a, b in zip(times[name][kind], times[binaries[0][0]][kind])] for kind in ("edit", "wall")}
            print(f"   {name} against {binaries[0][0]}, paired: " + ", ".join(f"{kind} {statistics.median(value):+.1f} ms" for kind, value in paired.items()), flush=True)
        if f"{layout}{users}" in TRACED:
            for name, binary in binaries:
                store, other = f"{package}/.supercov", f"{work}/kept-{layout}{users}-{name}"
                os.rename(other, store)
                traced(binary, package, f"{layout}{users}-{name}")
                os.rename(store, other)
