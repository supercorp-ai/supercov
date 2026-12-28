import json,re,sys,collections
R=re.compile(r"\b([a-z]+-attempt|[a-z]+-phase):[0-9a-f]{16,}\b")
def canon(n):
    if isinstance(n,dict): return {k:canon(n[k]) for k in sorted(n)}
    if isinstance(n,list): return sorted((canon(x) for x in n),key=json.dumps)
    return R.sub(r"\1:ID",n) if isinstance(n,str) else n
seen={"old":collections.defaultdict(lambda:[set() for _ in range(12)]),"new":collections.defaultdict(lambda:[set() for _ in range(12)])}
for v in seen:
    for i in range(12):
        for k,x in json.load(open(f"{sys.argv[1]}/fmt-{v}-{i+1}.json"))["evidence"].items():
            s=json.dumps(canon(x)); t=re.search(r'"testId": "([^"]*)"',s)
            t=t.group(1) if t else k
            seen[v][t][i]|=set(re.findall(r'cpp:[a-z]+:[0-9a-f.:a-z]+',s))
assert set(seen["old"])==set(seen["new"]), "other tests"
for t in seen["old"]:
    o,n=seen["old"][t],seen["new"][t]
    vo=set.union(*o)-set.intersection(*o); vn=set.union(*n)-set.intersection(*n)
    always=set.intersection(*o)^set.intersection(*n); ever=set.union(*o)^set.union(*n)
    if vo or vn or always or ever: print("VARIES",t,"old",len(vo),"new",len(vn),"always differs",len(always-vo-vn),"only one ever",len(ever))
print(len(seen["old"]),"tests compared over 12 runs each")
