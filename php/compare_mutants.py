"""The verdicts of the prototype and of Infection on the same mutants.

    compare_mutants.py <mutants.json> <judge directory> <infection json>
"""

import collections
import json
import pathlib
import sys

mutants = {m["n"]: m for m in json.load(open(sys.argv[1]))}
judge = pathlib.Path(sys.argv[2])
ours = {}
names = json.load(open(judge / "plan.json"))
planned = {m["n"]: m for m in names["mutants"]}
for row in json.load(open(judge / "results.json"))["results"]:
    ours[mutants[row["n"]]["id"]] = row
theirs = json.load(open(sys.argv[3]))
print("Infection:", theirs["stats"])
listed = theirs["verdicts"]
ids = {m["id"]: m for m in mutants.values()}
print(len(ids), "mutants of ours,", len(listed), "listed by Infection, in both", len(ids.keys() & listed.keys()))
word = {"escaped": "escaped", "killed": "killed", "errored": "error", "timeouted": "timeout", "uncovered": "uncovered", "syntaxErrors": "error", "ignored": "ignored"}
table = collections.Counter()
apart = []
for key, mutant in ids.items():
    a = ours[key]["v"] if key in ours else "uncovered"
    b = word[listed[key][0]] if key in listed else "not listed"
    table[(a, b)] += 1
    detected = lambda v: v in ("killed", "error", "timeout")
    if b in ("uncovered", "not listed") or a == "uncovered":
        continue
    if detected(a) != detected(b):
        apart.append((mutant, a, b, ours[key], listed[key]))
print("ours / Infection")
for (a, b), count in sorted(table.items()):
    print(f"  {a:10} {b:10} {count:6}")
judged = [k for k in ids if k in ours and k in listed and listed[k][0] not in ("uncovered", "ignored")]
print(f"judged by both {len(judged)}, same verdict {len(judged) - len(apart)}, different {len(apart)}")
kinds = collections.Counter((a, b, m["mutator"]) for m, a, b, _, _ in apart)
print(kinds.most_common(30))
for mutant, a, b, row, line in apart[: int(sys.argv[4]) if len(sys.argv) > 4 else 12]:
    print(f"- {mutant['n']} {mutant['file']}:{mutant['line']} {mutant['mutator']} ({mutant['kind']}) ours {a} [{row['how']}: {row['t'][:160]!r}] Infection {b}: {line[4][-300:]!r}")
