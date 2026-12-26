#!/usr/bin/env python3
"""Compares two lcov files line by line.

usage: compare.py <llvm-cov.lcov> <supercov.lcov> <package> [<out.json>]

A line counts where both tools have an opinion. Lines that only one has are
counted by what is on them, since llvm-cov covers whole regions, with their
blank lines, comments and braces.
"""
import collections, json, os, re, sys


def lcov(path, root):
    files, current = {}, None
    for line in open(path, errors="replace"):
        line = line.strip()
        if line.startswith("SF:"):
            name = line[3:]
            name = os.path.relpath(os.path.realpath(name), root) if name.startswith("/") else name
            current = files.setdefault(name, {})
        elif line.startswith("DA:") and current is not None:
            number, count = line[3:].split(",")[:2]
            current[int(number)] = max(current.get(int(number), 0), int(float(count)))
    return files


def shape(text):
    text = text.strip()
    if not text:
        return "blank"
    if text.startswith("//") or text.startswith("/*") or text.startswith("*"):
        return "comment"
    if re.fullmatch(r"[\s{}()\[\];,]*", text) or re.fullmatch(r"\}?\s*(else|do|defer|catch)?\s*\{?", text):
        return "brace"
    if text.startswith("#"):
        return "directive"
    return "code"


def main():
    package = os.path.realpath(sys.argv[3])
    a, b = lcov(sys.argv[1], package), lcov(sys.argv[2], package)
    totals, differ = collections.Counter(), []
    only_llvm, only_ours = collections.Counter(), collections.Counter()
    samples = collections.defaultdict(list)
    for name in sorted(set(a) & set(b)):
        text = open(os.path.join(package, name), errors="replace").read().split("\n")
        x, y = a[name], b[name]
        for line in sorted(set(x) | set(y)):
            code = text[line - 1] if line <= len(text) else ""
            if line in x and line in y:
                totals["both"] += 1
                if (x[line] > 0) == (y[line] > 0):
                    totals["same"] += 1
                elif shape(code) != "code":
                    totals["differ on braces"] += 1
                else:
                    differ.append([name, line, "llvm" if x[line] else "supercov", code.strip()[:140]])
            elif line in x:
                kind = shape(code)
                only_llvm[kind] += 1
                if kind == "code":
                    samples["llvm"].append([name, line, x[line] > 0, code.strip()[:140]])
            else:
                only_ours[shape(code)] += 1
                samples["supercov"].append([name, line, y[line] > 0, code.strip()[:140]])
    missing = sorted(n for n in set(a) - set(b) if not n.startswith(".."))
    result = {"files": len(set(a) & set(b)), "lines in both": totals["both"], "same": totals["same"], "differ on lines with only braces": totals["differ on braces"], "differ on code": len(differ),
              "only llvm-cov": dict(only_llvm), "only supercov": dict(only_ours), "files only in llvm-cov": missing[:40], "files only in supercov": sorted(set(b) - set(a))[:40]}
    print(json.dumps(result, indent=1))
    for row in differ[:int(os.environ.get("SHOW", "40"))]:
        print("  covered only by", row[2], f"{row[0]}:{row[1]}", row[3])
    for who in ("llvm", "supercov"):
        print(f"  code lines only in {who}: {len(samples[who])}")
        for row in samples[who][:int(os.environ.get("SAMPLES", "12"))]:
            print("     ", f"{row[0]}:{row[1]}", "covered" if row[2] else "missed", row[3])
    if len(sys.argv) > 4:
        json.dump({"result": result, "differ": differ, "samples": samples}, open(sys.argv[4], "w"), indent=0)


if __name__ == "__main__":
    main()
