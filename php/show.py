import collections, json, sys, os
d = sys.argv[1]
v = sys.argv[2] if len(sys.argv) > 2 else ""
for l in open(d + "/times.txt"): print("  ", l.strip())
r = json.load(open(d + "/judge" + v + "/results.json"))
print("  ", {k: round(v) for k, v in r["clock"].items()})
rows = r["results"]
print("  ", len(rows), dict(collections.Counter((x["how"], x["v"]) for x in rows)))
print("   sum of mutant time by how/verdict (s):", {k: round(v / 1000, 1) for k, v in sorted(collections.Counter({}).items())} or "", end="")
s = collections.defaultdict(float)
for x in rows: s[(x["how"], x["v"])] += x["ms"]
print({k: round(v / 1000, 1) for k, v in s.items()})
print("   why:", collections.Counter(x["t"][:70] for x in rows if x["v"] in ("error", "timeout")).most_common(8))
print("   slowest:", [(x["n"], x["how"], x["v"], round(x["ms"])) for x in sorted(rows, key=lambda x: -x["ms"])[:10]])
if os.path.exists(d + "/judge" + v + "/crash.txt"): print("   crashes:", collections.Counter(l.split(" in /")[0][:160] for l in open(d + "/judge" + v + "/crash.txt") if ":" in l and not l.startswith("#")).most_common(5))
