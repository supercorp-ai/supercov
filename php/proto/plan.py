"""plan.py <coverage results> <mutants.json> <out directory>

Which tests reach each mutant, from the coverage run."""

import collections
import glob
import json
import os
import pathlib
import struct
import sys

coverage, mutants, out = map(pathlib.Path, sys.argv[1:4])
NO_TEST = 0xFFFFFFFF
manifest = json.load(open(coverage.parent / "manifest.json"))
listed = json.load(open(coverage / "tests.json"))
names = [listed["tests"][str(i)] for i in range(len(listed["tests"]))]
times = {int(test): time for test, time in listed["times"].items()}

# key -> the tests that hit it, only for the keys a mutant asks for
wanted = {}
mutants = json.load(open(mutants))
starts = {}
for name, data in manifest.items():
    here = starts[name] = {}
    for statement in data["statements"]:
        here.setdefault(statement["offset"], []).extend(statement["keys"])
    for function in data["functions"]:
        here.setdefault(function["offset"], []).extend(function["keys"])
reach_of = {}
missing = collections.Counter()
for mutant in mutants:
    here = starts.get(mutant["file"], {})
    for offset in mutant["inside"]:
        if offset in here:
            keys = tuple(sorted(set(here[offset])))
            break
    else:
        keys = ()
        missing[mutant["mutator"]] += 1
    reach_of[mutant["n"]] = keys
    for key in keys:
        wanted[key] = set()
for path in glob.glob(f"{coverage}/*.bin"):
    data = open(path, "rb").read()
    at = 0
    while at < len(data):
        test, count = struct.unpack_from("<II", data, at)
        for key in struct.unpack_from(f"<{count}I", data, at + 8):
            if key in wanted:
                wanted[key].add(test)
        at += 8 + 4 * count

# A test that declares what it covers is only run for those lines, when asked.
declared = [entry and {file.removeprefix(listed["root"] + "/"): set(lines.values()) for file, lines in entry.items()} if entry is not None else None
            for entry in listed.get("declared", {}).values()]
covers = {int(test): declared[entry] for test, entry in listed.get("covers", {}).items()}

reach, number, planned = [], {}, []
uncovered = 0
for mutant in mutants:
    keys = reach_of[mutant["n"]]
    tests = set().union(*(wanted[key] for key in keys)) if keys else set()
    built = NO_TEST in tests
    tests.discard(NO_TEST)
    if covers:
        tests = {test for test in tests if covers.get(test) is None or mutant["line"] in covers[test].get(mutant["file"], ())}
    if not tests:
        uncovered += 1
        continue
    keys = tuple(sorted(tests)) if covers else keys
    if keys not in number:
        number[keys] = len(reach)
        reach.append(sorted(tests))
    planned.append({"n": mutant["n"], "kind": mutant["kind"], "file": mutant["file"], "reach": number[keys], "built": built})
files = {mutant["file"]: mutant["classes"] for mutant in mutants}
out.mkdir(parents=True, exist_ok=True)
(out / "plan.json").write_text(json.dumps({"names": names, "times": times, "reach": reach, "files": files, "mutants": planned}))
print(f"{len(mutants)} mutants, {uncovered} no test reaches, {len(planned)} to judge, "
      f"{sum(m['built'] for m in planned)} also reached while the suite is built; "
      f"{sum(len(reach[m['reach']]) for m in planned) / max(1, len(planned)):.0f} tests each; no statement for {dict(missing)}")
