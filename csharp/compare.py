#!/usr/bin/env python3
"""Compares the prototype's results with coverlet's and Stryker.NET's.

  compare.py coverage <prototype out> <coverlet coverage.json> <clone the prototype ran in>
  compare.py mutants  <verdicts.json> <mutation-report.json>
"""
import glob
import json
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path


def coverage(out, coverlet, repo):
    out = Path(out)
    map_ = json.loads((out / "coverage" / "map.json").read_text())
    hits = {int(k): v for k, v in json.loads((out / "summary-coverage.json").read_text())["hits"].items()}
    m, files = map_["map"], map_["files"]

    # Our lines: every line of a statement's own text (its head, for a compound statement).
    lines = defaultdict(lambda: defaultdict(list))
    bodies = defaultdict(list)
    for _, file, _, body, _ in m["functions"]:
        bodies[file].append(body)
    # So does the line of a switch expression's case: it runs only when that case is chosen.
    cases = defaultdict(lambda: defaultdict(list))
    for id_, file, at, kind, group in m["arms"]:
        if kind == "case":
            cases[file][at[0]].append(id_)
    for id_, file, head, _, kind in m["statements"]:
        # The lines of a function written inside a statement belong to that function.
        inner = [b for b in bodies[file] if (b[0], b[1]) > (head[0], head[1]) and (b[2], b[3]) <= (head[2], head[3]) and b[2] > b[0]]
        for line in range(head[0], head[2] + 1):
            if line > head[0] and cases[file][line]:
                lines[files[file]][line].append((any(hits.get(i) for i in cases[file][line]), "case"))
            elif not any(max(b[0], head[0] + 1) <= line <= b[2] and (line != b[2] or b[2] != head[2]) for b in inner):
                lines[files[file]][line].append((hits.get(id_, 0) > 0, kind))
    branches = defaultdict(lambda: defaultdict(list))
    for id_, file, at, kind, group in m["arms"]:
        branches[files[file]][at[0]].append((kind, hits.get(id_, 0) > 0))
    for d in m["decisions"]:
        for index, at in enumerate(d["conditions"]):
            for value in (1, 0):
                branches[files[d["file"]]][at[0]].append(("condition", any(hits.get(i) and v[index] == value for i, _, v in d["ends"])))

    theirs_lines, theirs_branches, members = defaultdict(dict), defaultdict(lambda: defaultdict(list)), defaultdict(dict)
    for path in coverlet if isinstance(coverlet, list) else [coverlet]:
        for module, documents in json.loads(Path(path).read_text()).items():
            if module != map_["assembly"] + ".dll":
                continue
            for document, classes in documents.items():
                for class_, methods in classes.items():
                    for method, data in methods.items():
                        for line, count in data["Lines"].items():
                            theirs_lines[document][int(line)] = max(theirs_lines[document].get(int(line), 0), count)
                            members[document][int(line)] = method
                        for b in data["Branches"]:
                            theirs_branches[document][b["Line"]].append((b["Offset"], b["Path"], b["Hits"] > 0))
    strip = lambda p: re.sub(r"^.*?/(coverlet|supercov)/", "", p)
    ours_by, theirs_by = {strip(f): f for f in lines}, {strip(f): f for f in theirs_lines}

    total, reasons, shown = Counter(), Counter(), defaultdict(list)
    for name in sorted(set(ours_by) | set(theirs_by)):
        # Code a generator wrote is on nobody's disk: coverlet counts it, we leave it out.
        source = Path(repo) / name
        if not source.exists():
            total["lines coverlet, generated code"] += len(theirs_lines.get(theirs_by.get(name), {}))
            continue
        text = source.read_text(encoding="utf-8-sig", errors="replace").split("\n")
        mine, other = lines.get(ours_by.get(name), {}), theirs_lines.get(theirs_by.get(name), {})
        for line in sorted(set(mine) | set(other)):
            code = text[line - 1].strip() if line <= len(text) else ""
            a = any(h for h, _ in mine[line]) if line in mine else None
            b = other[line] > 0 if line in other else None
            total["lines ours"] += a is not None
            total["lines coverlet"] += b is not None
            total["lines covered ours"] += bool(a)
            total["lines covered coverlet"] += bool(b)
            if a is not None and b is not None:
                total["lines in both"] += 1
                total["lines equal"] += a == b
                if a != b:
                    reason = "hit only by " + ("us" if a else "coverlet")
                    reasons[reason] += 1
                    shown[reason].append(f"{name}:{line}: {code[:120]}")
            else:
                if a is None:
                    reason = "coverlet only: a brace" if re.fullmatch(r"[{}]+[;,)]*", code) else "coverlet only: an auto-property" if re.search(r"\{\s*(get|set|init|internal|private|protected)\b[^=]*;\s*\}", code) else "coverlet only: other"
                else:
                    reason = "ours only"
                reasons[reason] += 1
                shown[reason].append(f"{name}:{line}: {code[:120]}")
        mine, other = branches.get(ours_by.get(name) or "", {}), theirs_branches.get(theirs_by.get(name) or "", {})
        for line in sorted(set(mine) | set(other)):
            code = text[line - 1].strip() if line <= len(text) else ""
            a, b = mine.get(line, []), other.get(line, [])
            total["branches ours"] += len(a)
            total["branches covered ours"] += sum(h for _, h in a)
            total["branches coverlet"] += len(b)
            total["branches covered coverlet"] += sum(h for *_, h in b)
            total["branch lines"] += 1
            if len(a) == len(b) and sum(h for _, h in a) == sum(h for *_, h in b):
                total["branch lines equal"] += 1
            else:
                kinds = "+".join(f"{n} {k}" for k, n in sorted(Counter(k for k, _ in a).items())) or "nothing"
                reason = f"branches: ours {kinds}, coverlet {len(b)}" if len(a) != len(b) else f"branches: same {len(a)} ({kinds}), covered ours {sum(h for _, h in a)}, coverlet {sum(h for *_, h in b)}"
                reasons[reason] += 1
                shown[reason].append(f"{name}:{line}: {code[:140]}")
    print(json.dumps(total, indent=1))
    for reason, n in reasons.most_common():
        print(f"{n:5} {reason}")
        for s in shown[reason][:4 if n > 4 else n]:
            print("        ", s)


def mutants(verdicts, report, repo=None):
    ours, theirs = json.loads(Path(verdicts).read_text()), json.loads(Path(report).read_text())
    files = ours["map"]["files"]
    strip = lambda p: re.sub(r"^.*?/(stryker-[a-z]+|supercov)/", "", p)
    # Ours has no comments; theirs keeps those inside the mutated code.
    plain = lambda s: re.sub(r"(?m)(^|\s)//.*$|/\*.*?\*/", "", s)
    bare = lambda s: re.sub(r"[\s()]+", "", plain(s)).rstrip(";") or ";"
    root = theirs["projectRoot"].rstrip("/")
    detected = {"Killed": "detected", "Timeout": "detected", "Crash": "detected", "RuntimeError": "detected", "Survived": "survived", "NoCoverage": "no coverage"}
    # A line added above a method for Stryker.NET's sake moves everything below it.
    def moved(at, line):
        if at not in added:
            source = Path(repo or ".") / at
            added[at] = [n for n, text in enumerate(source.read_text(encoding="utf-8-sig").split("\n"), 1) if re.match(r"\s*\[Zomp\.SyncMethodGenerator", text)] if repo and source.exists() else []
        for index, n in enumerate(added[at]):
            line -= line > n + index
        return line
    added = {}
    tests = {t["id"]: t["name"] for f in (theirs.get("testFiles") or {}).values() for t in f["tests"]}
    mine, other = {}, {}
    for id_, file, l, c, l2, c2, name, text, level, static, state in ours["map"]["map"]["mutants"]:
        status = ours["results"].get(str(id_), {}).get("status") if state == "built" else "Ignored" if state == "ignored" else "CompileError"
        mine[strip(files[file]), l, c, l2, c2, bare(text)] = (status, name, id_, state)
    for file, data in theirs["files"].items():
        at = strip(file if file.startswith("/") else f"{root}/{file}")
        for x in data["mutants"]:
            s, e = x["location"]["start"], x["location"]["end"]
            killers = sorted({tests.get(t, t).split("(")[0].strip() for t in x.get("killedBy") or []})
            other[at, moved(at, s["line"]), s["column"], moved(at, e["line"]), e["column"], bare(x["replacement"])] = (x["status"], x["mutatorName"], x["id"], x.get("statusReason") or "", killers, x.get("static"))
    print("ours", len(mine), dict(Counter(v[0] for v in mine.values())))
    print("theirs", len(other), dict(Counter(v[0] for v in other.values())))
    both = set(mine) & set(other)
    print("same mutant in both", len(both), "only ours", len(set(mine) - both), "only theirs", len(set(other) - both))
    table = Counter((mine[k][0], other[k][0]) for k in both)
    for (a, b), n in table.most_common():
        print(f"{n:6} ours {a:13} theirs {b}")
    decided = [k for k in both if mine[k][0] in detected and other[k][0] in detected]
    equal = [k for k in decided if detected[mine[k][0]] == detected[other[k][0]]]
    print(f"decided by both {len(decided)}, equal verdict {len(equal)} ({100 * len(equal) / max(1, len(decided)):.2f}%)")
    differ = sorted(set(decided) - set(equal))
    by = Counter((mine[k][0], other[k][0], "static" if other[k][5] else "", other[k][4][0] if len(other[k][4]) == 1 else f"{len(other[k][4])} tests") for k in differ)
    for (a, b, c, d), n in by.most_common(12):
        print(f"{n:6} ours {a}, theirs {b} {c} killed by {d}")
    for k in [k for k in differ if len(other[k][4]) != 1 or by[mine[k][0], other[k][0], "static" if other[k][5] else "", other[k][4][0]] < 6][:60]:
        killer = ours["results"].get(str(mine[k][2]), {}).get("killer")
        print("   ", k[0].split("/")[-1], f"{k[1]}:{k[2]}", mine[k][1], "->", k[5][:60], "| ours", mine[k][0], mine[k][2], (killer or "").split("|")[-1][-70:], "| theirs", other[k][0], other[k][2], [t.split(".")[-1] for t in other[k][4][:3]])
    for label, side, keys in (("only ours", mine, set(mine) - both), ("only theirs", other, set(other) - both)):
        print(label, dict(Counter((side[k][1], side[k][0]) for k in keys).most_common(14)))
        for k in sorted(keys)[:12]:
            print("   ", k[0].split("/")[-1], f"{k[1]}:{k[2]}-{k[3]}:{k[4]}", side[k][1], "->", k[5][:70], side[k][0])


if __name__ == "__main__":
    if sys.argv[1] == "coverage":
        coverage(sys.argv[2], sys.argv[3], sys.argv[4])
    else:
        mutants(*sys.argv[2:5])
