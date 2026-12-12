"""Time both schedules from the same pristine measurement on one runner."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import time

tmp = Path(os.environ["RUNNER_TEMP"])
name = os.environ["FIXTURE"]
repo = tmp / name
out = tmp / "results"
out.mkdir()
if name == "javascript-node-test":
    shutil.copytree(Path("tests/compat/fixtures") / name, repo)
    subprocess.run(["git","init","-q"],cwd=repo,check=True)
    tests = ["node","--test","test/price.test.js","test/label.test.js"]
else:
    project = next(x for x in json.load(open("benchmarks/mutation/corpus.json"))["projects"] if x["name"]==name)
    subprocess.run(["git","clone","-q",project["repo"],repo],check=True)
    subprocess.run(["git","checkout","-q",project["commit"]],cwd=repo,check=True)
    subprocess.run(["npx","-y","pnpm@"+project["pnpm"],"install","--frozen-lockfile"],cwd=repo,check=True)
    tests = ["./node_modules/.bin/vitest","run"]

def run(*args, binary="new", **kw):
    start = time.monotonic()
    process = subprocess.run([tmp/"cli"/("supercov-"+binary)/"supercov",*args],cwd=repo,check=True,stdout=subprocess.PIPE,**kw)
    return time.monotonic()-start, process.stdout

run("--",*tests,env=dict(os.environ,SUPERCOV_MUTANTS="1"))
runs=repo/".supercov/runs"
seed, = runs.iterdir()
shutil.copytree(seed,tmp/"baseline")
run("runs","latest","mutants","test","--json")
history=tmp/"history.json"
shutil.copyfile(seed/"strong-mutation.json",history)
seed.rename(tmp/"training")
shutil.copytree(tmp/"baseline",seed)
planning, data=run("runs","latest","mutants","test","--plan","--json","--plan-shards","4","--cost-history",history)
plan=tmp/"plan.json"
plan.write_bytes(data)
expected=json.loads(data)["shardPlan"]["owners"]
assert expected
rows=[]
reference=None
for iteration,layout in enumerate(["native","balanced","balanced","native"]):
    folder=out/str(iteration)
    folder.mkdir()
    statuses={}
    times=[]
    inputs=[]
    holding=tmp/f"inputs-{iteration}"
    holding.mkdir()
    for shard in range(1,5):
        args=["mutants","--json","--shard",f"{shard}/4"]
        if layout=="balanced":
            args.extend(["--shard-plan",plan])
        elapsed,_=run(*args,"--",*tests)
        times.append(elapsed)
        worker, = [f for f in runs.iterdir() if f!=seed]
        verdicts=json.loads((worker/"strong-mutation.json").read_text())["mutants"]
        assert statuses.keys().isdisjoint(verdicts)
        statuses.update({k:v["status"] for k,v in verdicts.items()})
        inputs.append(worker.name)
        worker.rename(holding/worker.name)
    (folder/"statuses.json").write_text(json.dumps(statuses,sort_keys=True))
    for ident in inputs:
        (holding/ident).rename(runs/ident)
    merge={}
    for variant in (["base","new"] if iteration%2==0 else ["new","base"]):
        merge[variant],_=run("merge",*inputs,binary=variant)
        merged,=[f for f in runs.iterdir() if f!=seed and f.name not in inputs]
        merged.rename(holding/variant)
    for ident in inputs:
        (runs/ident).rename(holding/ident)
    if reference is None:
        reference=statuses
    rows.append(dict(layout=layout,seconds=times,critical=max(times),total=sum(times),planning=planning,merge=merge,mutants=len(statuses),missing=len(expected.keys()-statuses.keys()),differences=sum(reference.get(k)!=statuses.get(k) for k in reference.keys()|statuses.keys())))
    (out/"results.json").write_text(json.dumps(rows,indent=2))
    print(rows[-1],flush=True)
assert all(row["differences"]==0 and row["missing"]==0 for row in rows)
