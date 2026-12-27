"""What the first question after a run costs, and where its threads spend it.
firstq.py <directory of projects> <directory of stored runs> <binary>"""
import glob, json, os, re, resource, shutil, statistics, subprocess, sys, time
from collections import defaultdict

projects, stores, binary = sys.argv[1:4]
places = []
for at in sorted(glob.glob(f"{projects}/*/project-supercov")):
    runs = sorted(glob.glob(f"{at}/.supercov/runs/*/run.json"), key=os.path.getmtime)
    if runs:
        places.append((os.path.basename(os.path.dirname(at)), at, os.path.basename(os.path.dirname(runs[-1]))))
for run in sorted(glob.glob(f"{stores}/*/*/run.json")):
    name = os.path.basename(os.path.dirname(run))
    ident = json.load(open(run))["id"]
    at = f"{projects}/stored-{name}"
    into = f"{at}/.supercov/runs/{ident}"
    os.makedirs(into, exist_ok=True)
    for file in os.listdir(os.path.dirname(run)):
        if not file.startswith("query-index"):
            shutil.copy(f"{os.path.dirname(run)}/{file}", into)
    places.append((name, at, ident))

SHORT = re.compile(r"<[^<>]*>")


def named(function):
    function = re.sub(r"::h[0-9a-f]{16}$", "", function)
    function = re.sub(r"\+0x[0-9a-f]+$", "", function)
    while True:
        shorter = SHORT.sub("", function)
        if shorter == function:
            return function[-100:]
        function = shorter


OURS = re.compile(r"supercov_engine::|supercov::")
PASSED_OVER = re.compile(r"threads::|fault::|std::|core::|__rust")


def look(data, runs, frequency):
    text = subprocess.run(["perf", "script", "--no-inline", "-i", data, "-F", "comm,pid,tid,time,event,ip,sym"],
                          capture_output=True, text=True, errors="replace").stdout
    threads = defaultdict(list)
    for block in text.split("\n\n"):
        lines = [line for line in block.split("\n") if line.strip()]
        head = re.match(r"\s*(.+?)\s+(\d+)/(\d+)\s+([\d.]+):", lines[0]) if len(lines) > 1 else None
        if not head:
            continue
        stack = [named(line.split(None, 1)[1]) for line in lines[1:] if len(line.split(None, 1)) == 2]
        threads[(head.group(2), head.group(3))].append((float(head.group(4)), stack))
    starts = {}
    for (process, _), samples in threads.items():
        first = min(at for at, _ in samples)
        starts[process] = min(starts.get(process, first), first)
    groups = defaultdict(list)
    for (process, thread), samples in threads.items():
        roots = defaultdict(int)
        for _, stack in samples:
            for name in reversed(stack):
                if OURS.search(name) and not PASSED_OVER.search(name):
                    roots[name] += 1
                    break
        root = "main" if process == thread else max(roots, key=roots.get) if roots else "nothing of ours"
        groups[root].append((process, samples))
    each = 1000 / frequency / runs
    order = sorted(groups.items(), key=lambda item: -sum(len(samples) for _, samples in item[1]))
    whole = sum(len(samples) for samples in threads.values())
    print(f"  all threads {whole * each:.1f} ms a run")
    for root, found in order[:14]:
        total = sum(len(samples) for _, samples in found)
        began = statistics.median(min(at for at, _ in samples) - starts[process] for process, samples in found)
        ended = statistics.median(max(at for at, _ in samples) - starts[process] for process, samples in found)
        print(f"  -- {root}: {len(found) / runs:.1f} threads a run, {total * each:.1f} ms a run, from {began * 1000:.0f} to {ended * 1000:.0f} ms")
        inclusive, self_ = defaultdict(int), defaultdict(int)
        for _, samples in found:
            for _, stack in samples:
                self_[stack[0]] += 1
                for name in set(stack):
                    inclusive[name] += 1
        most = 70 if root == "main" else 30
        for name, count in sorted(inclusive.items(), key=lambda item: -item[1])[:most]:
            if count * each >= 0.3:
                print(f"     {count * each:8.2f} {self_[name] * each:8.2f}  {name}")
        print("     by themselves: " + "; ".join(f"{name[-60:]} {count * each:.1f}" for name, count in sorted(self_.items(), key=lambda item: -item[1])[:16]))


def clear(at, ident):
    for file in glob.glob(f"{at}/.supercov/runs/{ident}/query-index*"):
        os.remove(file)


for name, at, ident in places:
    walls, users, systems = [], [], []
    for _ in range(9):
        clear(at, ident)
        before = resource.getrusage(resource.RUSAGE_CHILDREN)
        began = time.time()
        done = subprocess.run([binary, "runs", ident, "--json"], cwd=at, capture_output=True, text=True)
        walls.append(time.time() - began)
        after = resource.getrusage(resource.RUSAGE_CHILDREN)
        users.append(after.ru_utime - before.ru_utime); systems.append(after.ru_stime - before.ru_stime)
    again = []
    for _ in range(9):
        began = time.time(); subprocess.run([binary, "runs", ident, "--json"], cwd=at, capture_output=True); again.append(time.time() - began)
    folder = f"{at}/.supercov/runs/{ident}"
    size = {file: os.path.getsize(f"{folder}/{file}") for file in os.listdir(folder)}
    print(f"\n== {name}: exit {done.returncode}, first {statistics.median(walls) * 1000:.0f} ms (user {statistics.median(users) * 1000:.0f}, system {statistics.median(systems) * 1000:.0f}), again {statistics.median(again) * 1000:.0f} ms; "
          f"evidence {size.get('evidence.raw.gz', 0) / 1e6:.2f} MB, index {size.get('query-index.v1.bin', 0) / 1e6:.1f} MB")
    runs = 1 if statistics.median(walls) > 2 else 5
    script = f"{projects}/loop.sh"
    with open(script, "w") as file:
        file.write(f"for i in $(seq {runs}); do rm -f .supercov/runs/{ident}/query-index*; {binary} runs {ident} --json > /dev/null 2>&1; done\n")
    data = f"{projects}/perf.data"
    done = subprocess.run(["perf", "record", "-q", "-F", "8000", "-g", "-o", data, "bash", script], cwd=at, capture_output=True, text=True)
    if done.returncode:
        print("   ", done.stderr[-300:])
    look(data, runs, 8000)
    os.remove(data)
