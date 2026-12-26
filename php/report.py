"""report.py <manifest.json> <evidence>: the run's totals, by the prototype's data.

Stands in for the report a coverage driver's run ends with."""

import array
import glob
import json
import struct
import sys

manifest = json.load(open(sys.argv[1]))
every = set()
tests = 0
for path in glob.glob(f"{sys.argv[2]}/*.bin"):
    data = open(path, "rb").read()
    at = 0
    while at < len(data):
        test, count = struct.unpack_from("<II", data, at)
        every.update(array.array("I", data[at + 8 : at + 8 + 4 * count]))
        tests += test != 0xFFFFFFFF
        at += 8 + 4 * count


def share(part, whole):
    return f"{part} of {whole} ({100 * part / whole:.1f}%)" if whole else "none"


statements = [any(k in every for k in s["keys"]) for f in manifest.values() for s in f["statements"]]
functions = [any(k in every for k in s["keys"]) for f in manifest.values() for s in f["functions"]]
ways = [any(k in every for k in keys) for f in manifest.values() for b in f["branches"] for keys in b["outcomes"].values()]
ways += [any(k in every for k in d[side]) for f in manifest.values() for d in f["decisions"] if d["kind"] != "value" for side in ("true", "false")]


def shown(vectors, index):
    """Masking MC/DC, as in Supercov's engine: two vectors that differ in this
    condition and in the outcome, and in no other condition both evaluated."""
    for a, x in vectors:
        for b, y in vectors:
            if x != y and {a[index], b[index]} == {"T", "F"} and all(
                i == index or p == q or p == "-" or q == "-" for i, (p, q) in enumerate(zip(a, b))
            ):
                return True
    return False


conditions = []
for f in manifest.values():
    for d in f["decisions"]:
        vectors = [(v, bool(o)) for v, o, k in d["vectors"] if k in every]
        conditions += [shown(vectors, i) for i in range(len(d["conditions"]))]
print(f"{tests} records of tests; statements {share(sum(statements), len(statements))}; functions {share(sum(functions), len(functions))}; "
      f"branches {share(sum(ways), len(ways))}; MC/DC conditions {share(sum(conditions), len(conditions))}")
