#!/usr/bin/env python3
"""Compares what tree-sitter's Swift grammar and SwiftSyntax find in the same files.

usage: parsers.py <tsdump> <ssdump> <folder of packages>
"""
import collections, concurrent.futures, os, subprocess, sys

TS, SS, ROOT = sys.argv[1:4]
NESTING = {"bool-lhs", "bool-rhs", "cmp", "tern-cond", "tern-else"}


def files(package):
    out = []
    for folder, names, found in os.walk(os.path.join(ROOT, package)):
        names[:] = [n for n in names if not n.startswith(".")]
        out += [os.path.join(folder, f) for f in found if f.endswith(".swift")]
    return sorted(out)


def facts(tool, paths):
    text = subprocess.run([tool, "-"], input="\n".join(paths) + "\n", capture_output=True, text=True, check=True).stdout
    out, current = {}, None
    for line in text.splitlines():
        parts = line.split(" ")
        if parts[0] == "file":
            current = out[line[5:].rsplit(" ", 2)[0]] = {"errors": int(parts[-2]), "facts": collections.Counter()}
        elif parts[0] != "error":
            current["facts"][line] += 1
    return out


def one(package):
    paths = files(package)
    ts, ss = facts(TS, paths), facts(SS, paths)
    row = {"package": package, "files": len(ss), "ts_error": 0, "ss_error": 0, "wrong_files": 0, "silent": 0}
    missing, extra, total, examples = collections.Counter(), collections.Counter(), collections.Counter(), {}
    for path, right in ss.items():
        left = ts.get(path, {"errors": 1, "facts": collections.Counter()})
        row["ts_error"] += left["errors"] > 0
        row["ss_error"] += right["errors"] > 0
        lost, new = right["facts"] - left["facts"], left["facts"] - right["facts"]
        # What stays wrong when operators are nested again by Swift's own rules.
        structural = [f for f in list(lost) + list(new) if f.split(" ")[0] not in NESTING]
        row["structural"] = row.get("structural", 0) + bool(structural)
        row["structural_silent"] = row.get("structural_silent", 0) + (bool(structural) and left["errors"] == 0)
        for fact, n in right["facts"].items():
            total[fact.split(" ")[0]] += n
        for fact, n in lost.items():
            missing[fact.split(" ")[0]] += n
            if left["errors"] == 0:
                examples.setdefault(fact.split(" ")[0], []).append((path, fact))
        for fact, n in new.items():
            extra[fact.split(" ")[0]] += n
        if lost or new:
            row["wrong_files"] += 1
            row["silent"] += left["errors"] == 0
    return row, total, missing, extra, examples


packages = sorted(p for p in os.listdir(ROOT) if os.path.isdir(os.path.join(ROOT, p)))
with concurrent.futures.ThreadPoolExecutor(4) as pool:
    results = list(pool.map(one, packages))
print(f"{'package':32}{'files':>7}{'ts errors':>11}{'ss errors':>11}{'differ':>9}{'silently':>10}{'differ beyond nesting':>23}{'silently':>10}")
SUM = dict.fromkeys(["files", "ts_error", "ss_error", "wrong_files", "silent", "structural", "structural_silent"], 0)
total, missing, extra, examples = collections.Counter(), collections.Counter(), collections.Counter(), {}
for row, t, m, e, x in results:
    print(f"{row['package']:32}{row['files']:>7}{row['ts_error']:>11}{row['ss_error']:>11}{row['wrong_files']:>9}{row['silent']:>10}{row.get('structural', 0):>23}{row.get('structural_silent', 0):>10}")
    for key in SUM: SUM[key] += row.get(key, 0)
    total += t; missing += m; extra += e
    for kind, found in x.items():
        examples.setdefault(kind, []).extend(found[:3])
print(f"{'all':32}{SUM['files']:>7}{SUM['ts_error']:>11}{SUM['ss_error']:>11}{SUM['wrong_files']:>9}{SUM['silent']:>10}{SUM['structural']:>23}{SUM['structural_silent']:>10}")
print(f"\n{'fact':12}{'SwiftSyntax':>12}{'missing in ts':>15}{'extra in ts':>13}")
for kind in sorted(total):
    print(f"{kind:12}{total[kind]:>12}{missing[kind]:>15}{extra[kind]:>13}")
if os.environ.get("EXAMPLES"):
    for kind, found in sorted(examples.items()):
        for path, fact in found[:int(os.environ["EXAMPLES"])]:
            _, start, end = fact.split(" ")
            data = open(path, "rb").read()
            print(f"--- {kind} {os.path.relpath(path, ROOT)}:{data[:int(start)].count(10) + 1}: {data[int(start):int(end)].decode(errors='replace')[:150]!r}")
