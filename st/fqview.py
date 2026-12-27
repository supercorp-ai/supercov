# fqview.py <runs dir> <base> <new> <rounds>: every query's answer in every view, and first-question times with the index's size.
import glob, os, statistics, subprocess, sys, time, json
root, base, new, rounds = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4])
def clear(into):
    for f in glob.glob(into + "/*.index*") + glob.glob(into + "/query-index*"): os.remove(f)
bad = 0
for run in sorted(glob.glob(root + "/*/run_*")):
    name, ident = run.split("/")[-2:]; at = f"{root}/at/{name}"; into = f"{at}/.supercov/runs/{ident}"
    os.makedirs(f"{at}/.supercov/runs", exist_ok=True)
    if not os.path.exists(into): os.rename(run, into)
    if not os.path.exists(into + '/test-executions.json'): print(name, 'has no executions, left out'); continue
    ask = lambda b, *a: subprocess.run([b, *a, "--json"], cwd=at, capture_output=True)
    qs = [["runs"]] + [["runs", ident, *q] for q in ([], ["gaps", "--limit", "1000"], ["files", "--limit", "1000"], ["kinds"], ["runners"], ["scope"], ["limitations"], ["gaps", "--kind", "unit"])]
    got = {}
    first = ask(base, "runs", ident, "files", "--limit", "3")
    try: paths = [f["file"] for f in json.loads(first.stdout)["data"]["files"]][:3]
    except Exception as e: paths = []; print(name, "no files", first.stdout[:200], e)
    qs += [["runs", ident, "file", p] for p in paths]
    tests = [x['test'] for x in json.load(open(into + '/test-executions.json'))['tests'][:3]]
    qs += [["runs", ident, "test", t["name"]] for t in tests]
    for b in (base, new):
        clear(into)
        got[b] = {(v, *q): (r.returncode, r.stdout, r.stderr) for v in ("all", "passed", "failed") for q in qs for r in [ask(b, *q, "--filter", v)]}
    diff = [k for k in got[base] if got[base][k] != got[new][k]]; bad += len(diff)
    ok = sum(r[0] == 0 for r in got[base].values())
    took = {}; size = {}
    for i in range(rounds):
        for b in (base, new) if i % 2 == 0 else (new, base):
            for v in ("all", "passed"):
                clear(into); t = time.perf_counter(); ask(b, "runs", ident, "--filter", v)
                took.setdefault((b, v), []).append((time.perf_counter() - t) * 1000)
                size[b, v] = sum(os.path.getsize(f) for f in glob.glob(into + "/*.index") + glob.glob(into + "/query-index*"))
    m = lambda b, v: f"{statistics.median(took[b, v]):.0f}ms {size[b, v]/1e6:.0f}MB" if rounds else ""
    print(f"{name:20} asked {len(got[base])} ok {ok} different {len(diff)} | all {m(base,'all')} -> {m(new,'all')} | passed {m(base,'passed')} -> {m(new,'passed')}", flush=True)
    for k in diff[:3]: print("   ", k, got[base][k][0], got[new][k][0], got[new][k][2][:200], got[base][k][1][:150], got[new][k][1][:150])
print("DIFFERENT:", bad)
