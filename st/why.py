# why.py <repository> <directory> <name=binary>...: which test files take another time plain than measured, and why.
import collections, json, os, re, subprocess, sys, time
repo, directory = sys.argv[1:3]
binaries = [tuple(a.split("=", 1)) for a in sys.argv[3:]]
work = os.environ["RUNNER_TEMP"] + "/w"; os.makedirs(work, exist_ok=True); tree = f"{work}/{repo.split('/')[1]}"
def sh(command, cwd, limit, env=None):
    started = time.time()
    r = subprocess.run(["bash", "-c", command], cwd=cwd, capture_output=True, text=True, errors="replace", timeout=limit, env={**os.environ, **(env or {})})
    return r.returncode, re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", r.stdout + r.stderr), time.time() - started
print(sh(f"git clone -q --depth 1 https://github.com/{repo} {tree}; git -C {tree} log -1 --format=%H", work, 300)[1].strip())
code, out, took = sh("pnpm install --frozen-lockfile", tree, 900); print("install", code, f"{took:.0f} s")
cwd = f"{tree}/{directory}"
def files(path):
    found = {}
    for file in json.load(open(path))["testResults"]:
        name = re.sub(r"^.*?/(?:\.supercov/workspaces/.*?/)?(?=(?:test|src)/)", "", file["name"])
        tests = {t["fullName"]: t.get("duration") or 0 for t in file["assertionResults"]}
        found[name] = (file["endTime"] - file["startTime"], tests)
    return found
runs = {}
for name, binary in [("plain", None), *binaries, ("plain", None)]:
    at = f"{work}/{name}.json"
    command = f"npx vitest run --reporter=default --reporter=json --outputFile={at}"
    if binary: command = f"{binary} -- {command}"
    code, out, took = sh(command, cwd, 1200, {"CI": "1", "SUPERCOV_PHASE_TIMING": "1"})
    print(f"\n== {name}: exit {code} {took:.1f} s")
    for line in out.splitlines():
        if re.match(r"\s*(Duration|Test Files|Tests)\s", line): print("  ", line.strip()[:300])
    try: runs[name] = files(at)
    except Exception as error: print("   no report:", error)
other = next(name for name, _ in binaries)
if "plain" in runs and other in runs:
    a, b = runs["plain"], runs[other]
    print("\n== files, ms plain and measured, by the difference")
    order = sorted(set(a) & set(b), key=lambda f: a[f][0] - b[f][0], reverse=True)
    for f in order[:25]: print(f"   {a[f][0]:9.0f} {b[f][0]:9.0f}  {f}")
    print("   ..."); 
    for f in order[-8:]: print(f"   {a[f][0]:9.0f} {b[f][0]:9.0f}  {f}")
    print("== tests, by the difference")
    both = [(a[f][1][t] - b[f][1][t], a[f][1][t], b[f][1][t], f, t) for f in order for t in a[f][1] if t in b[f][1]]
    for d, x, y, f, t in sorted(both, reverse=True)[:25]: print(f"   {x:9.0f} {y:9.0f}  {f} > {t[:100]}")
    print("   sums", sum(x for _, x, _, _, _ in both), sum(y for _, _, y, _, _ in both))
# Where the processors spend it.
for name, binary in [("plain", None), *binaries]:
    prof = f"{work}/prof-{name}"; os.makedirs(prof, exist_ok=True)
    command = "npx vitest run"
    if binary: command = f"{binary} -- {command}"
    code, out, took = sh(command, cwd, 1500, {"CI": "1", "NODE_OPTIONS": f"--cpu-prof --cpu-prof-interval=2000 --cpu-prof-dir={prof}"})
    print(f"\n== profile of {name}: exit {code} {took:.1f} s, {len(os.listdir(prof))} processes")
    total = collections.Counter(); places = collections.Counter()
    for file in os.listdir(prof):
        try: p = json.load(open(f"{prof}/{file}"))
        except Exception: continue
        nodes = {n["id"]: n for n in p["nodes"]}
        for sample, delta in zip(p["samples"], p["timeDeltas"]):
            call = nodes[sample]["callFrame"]
            if call["functionName"] in ("(idle)", "(program)"): total[call["functionName"]] += delta; continue
            url = re.sub(r"^.*node_modules/", "", call["url"]); url = re.sub(r"^.*/xstate/", "", url)
            total["busy"] += delta
            places[f"{call['functionName'] or '(anonymous)'} {url[-90:]}:{call['lineNumber']}"] += delta
    print("   ", {k: round(v / 1e6, 1) for k, v in total.items()}, "s")
    for place, spent in places.most_common(45): print(f"   {spent/1e6:8.2f} s  {place}")
