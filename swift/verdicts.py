#!/usr/bin/env python3
"""Matches Muter's mutants with the prototype's and compares the verdicts.

usage: verdicts.py <muter stryker report> <supercov mutants> <added lines> <out>
"""
import collections, json, sys

report, ours = json.load(open(sys.argv[1])), json.load(open(sys.argv[2]))
shifts = json.load(open(sys.argv[3]))
SAME = {"Killed": "killed", "Survived": "survived", "Timeout": "killed", "RuntimeError": "killed", "NoCoverage": "survived"}
MINE = {"killed": "killed", "survived": "survived", "timeout": "killed", "not reached": "survived"}


def back(name, line):
    """A line of the commented copy as a line of the original."""
    return line - sum(1 for i, a in enumerate(shifts.get(name, [])) if a + i < line)


theirs, ignored = {}, 0
for name, file in report["files"].items():
    for m in file["mutants"]:
        if m["status"] == "Ignored":
            ignored += 1
            continue
        # Muter's range of a ternary starts where the whole expression does, so only its end can match.
        place = m["location"]["end" if m["mutatorName"] == "SwapTernary" else "start"]
        theirs[(name, back(name, place["line"]), place["column"], m["mutatorName"])] = m
mine = {(m["path"], *((m["endLine"], m["endColumn"]) if m["operator"] == "SwapTernary" else (m["line"], m["column"])), m["operator"]): m for m in ours}
both = sorted(set(theirs) & set(mine))
table, differ = collections.Counter(), []
for key in both:
    a, b = SAME.get(theirs[key]["status"], theirs[key]["status"]), MINE[mine[key]["status"]]
    table[(a, b)] += 1
    if a != b:
        differ.append({"at": key, "muter": theirs[key]["status"], "supercov": mine[key]["status"], "before": mine[key]["before"], "after": mine[key]["after"], "replacement": theirs[key]["replacement"][:80], "tests": mine[key]["tests"]})
result = {"muter": len(theirs), "muter ignored": ignored, "supercov": len(mine), "both": len(both), "same": sum(n for (a, b), n in table.items() if a == b), "differ": differ,
          "table": {f"muter {a}, supercov {b}": n for (a, b), n in table.items()},
          "only muter": [[*k, theirs[k]["status"]] for k in sorted(set(theirs) - set(mine))],
          "only supercov": [[*k, mine[k]["status"]] for k in sorted(set(mine) - set(theirs))]}
json.dump(result, open(sys.argv[4], "w"), indent=0)
print({k: (len(v) if isinstance(v, list) else v) for k, v in result.items()})
for d in differ[:40]:
    print("  ", d)
for who in ("only muter", "only supercov"):
    print(who, collections.Counter(k[3] for k in result[who]))
    for row in result[who][:10]:
        print("  ", row)
