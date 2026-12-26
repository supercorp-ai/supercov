#!/usr/bin/env python3
"""Joins the prototype's verdicts with Mull's by mutator and place.

usage: compare.py <mull-verdicts.json> <verdicts.json> [-v]
"""

import collections
import json
import sys

DETECTED = {"killed", "timeout", "crashed", "abnormal"}


def group(status):
    return "detected" if status in DETECTED else status


def main():
    mull = json.load(open(sys.argv[1]))
    ours = json.load(open(sys.argv[2]))
    verbose = "-v" in sys.argv
    key = lambda r: (r["mutator"], r["file"], r["line"], r["column"])
    a, b = {}, {}
    rank = {"detected": 0, "survived": 1, "uncovered": 2, "dry": 3, "invalid": 4}
    for rows, into in ((mull, a), (ours, b)):
        for row in rows:
            k = key(row)
            if k not in into or rank[group(row["status"])] < rank[group(into[k]["status"])]:
                into[k] = row
    both = sorted(set(a) & set(b))
    table = collections.Counter((group(a[k]["status"]), group(b[k]["status"])) for k in both)
    print(f"Mull {len(a)}, ours {len(b)}, both {len(both)}, only Mull {len(set(a) - set(b))}, only ours {len(set(b) - set(a))}")
    for (m, o), count in sorted(table.items(), key=lambda x: -x[1]):
        print(f"  Mull {m:10} ours {o:10} {count}")
    for name, only in (("only Mull", set(a) - set(b)), ("only ours", set(b) - set(a))):
        rows = a if name == "only Mull" else b
        print(name, dict(collections.Counter(k[0] for k in only)), dict(collections.Counter(group(rows[k]["status"]) for k in only)))
        if verbose:
            for k in sorted(only, key=lambda k: k[1:])[:60]:
                print("   ", *k, rows[k]["status"])
    if verbose:
        for k in both:
            if group(a[k]["status"]) != group(b[k]["status"]):
                print("   differs", *k, "Mull:", a[k]["status"], a[k].get("by"), "ours:", b[k]["status"], b[k].get("by"))


main()
