
set -e; b=$1
cat /sys/kernel/mm/transparent_hugepage/enabled
git clone -q --depth 1 -b 3.1.4 https://github.com/pallets/jinja j && cd j
python -m venv .venv && .venv/bin/pip install -q -e . pytest==8.3.3 trio slipcover==1.1.0
echo '.supercov/' >> .git/info/exclude
cat > /tmp/ab.py <<'P'
import subprocess,sys,time,re,statistics as st,resource
b=sys.argv[1]; T=".venv/bin/python -m pytest -q -p no:cacheprovider".split()
slip=".venv/bin/python -m slipcover --branch --json --out s.json --source src/jinja2 -m pytest -q -p no:cacheprovider -W ignore::pytest.PytestAssertRewriteWarning".split()
arms={"plain":T,"slip":slip,"old":[b+"/old","--"]+T,"new":[b+"/new","--"]+T,"new-lb":[b+"/new","--metric","lines","--metric","branches","--"]+T}
W={k:[] for k in arms}; P={k:[] for k in arms}; C={k:[] for k in arms}
for i in range(23):
    for k,c in arms.items():
        r0=resource.getrusage(resource.RUSAGE_CHILDREN); a=time.perf_counter(); r=subprocess.run(c,capture_output=True,text=True); w=(time.perf_counter()-a)*1000; r1=resource.getrusage(resource.RUSAGE_CHILDREN)
        if i<2: continue
        W[k].append(w); C[k].append(((r1.ru_utime-r0.ru_utime)*1000,(r1.ru_stime-r0.ru_stime)*1000))
        m=re.search(r"passed.* in ([\d.]+)s",r.stdout); d={"pytest":float(m[1])*1000}
        t=re.search(r"timings (.*)",r.stderr+r.stdout)
        if t:
            d.update({x.split("=")[0]:float(x.split("=")[1][:-2]) for x in t[1].split()})
            d["outside"]=w-d["total"]; d["around-pytest"]=d["tests"]-d["pytest"]
        else: d["around-pytest"]=w-d["pytest"]
        P[k].append(d)
for k in arms:
    print("RES %-7s median %.0f min %.0f user %.0f sys %.0f |"%(k,st.median(W[k]),min(W[k]),st.median(x[0] for x in C[k]),st.median(x[1] for x in C[k]))," ".join("%s=%.0f"%(n,st.median(d[n] for d in P[k])) for n in P[k][0]))
P
python /tmp/ab.py $b
SUPERCOV_VERBOSE=1 $b/new -- $t 2>&1 | grep -a "python evidence" | sed 's/^/RES /'
