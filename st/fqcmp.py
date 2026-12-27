# fqcmp.py <runs dir> <rounds> name=binary...: first-question time by run, and whether every index is the first binary's.
import glob, hashlib, os, shutil, subprocess, sys, time, statistics
root, rounds = sys.argv[1], int(sys.argv[2]); bins = [a.split("=",1) for a in sys.argv[3:]]
bad = 0
for run in sorted(glob.glob(root + "/*/run_*")):
    name, ident = run.split("/")[-2:]
    at = f"{root}/at/{name}"; into = f"{at}/.supercov/runs/{ident}"
    if not os.path.exists(into): shutil.copytree(run, into)
    took = {n: [] for n, _ in bins}; seen = {}
    for i in range(rounds):
        for n, b in (bins if i % 2 == 0 else bins[::-1]):
            for f in glob.glob(into + "/*.index") + glob.glob(into + "/query-index*"): os.remove(f)
            t = time.perf_counter()
            r = subprocess.run([b, "runs", ident, "--json"], cwd=at, capture_output=True)
            took[n].append((time.perf_counter() - t) * 1000)
            h = hashlib.sha256(r.stdout)
            for f in [f for f in sorted(glob.glob(into + "/*index*")) if not f.endswith(".verified")]: h.update(open(f, "rb").read()[4096 if f.endswith(".bin") else 0:])
            seen.setdefault(n, set()).add((r.returncode, h.hexdigest()[:10]))
    base = seen[bins[0][0]]
    same = all(s == base and len(s) == 1 for s in seen.values()); bad += not same
    print(f"{name:20} " + "  ".join(f"{n} {statistics.median(t):6.0f}" for n, t in took.items()) + ("  same" if same else f"  DIFFERENT {seen}"), flush=True)
print("DIFFERENT:", bad)
