#!/usr/bin/env python3
"""Joins the prototype's coverage with Clang's by position.

usage: compare_coverage.py <llvm.json> <coverage.json> <source root> [-v]
Clang's paths are matched by their ending.
"""

import bisect
import collections
import json
import pathlib
import re
import sys


def segments_at(segments):
    """Clang's execution count at a position, None where no code was compiled."""
    keys = [(s[0], s[1]) for s in segments]

    def at(line, column):
        i = bisect.bisect_right(keys, (line, column)) - 1
        if i < 0:
            return None
        _, _, count, has_count, _, gap = segments[i][:6]
        return count if has_count and not gap else None

    return at


def shape(lines, line, column):
    """What stands where only Clang counts a branch."""
    text = lines[line - 1] if line <= len(lines) else ""
    rest = text[column - 1:]
    if re.match(r"(case\b|default\b)", rest):
        return "a switch case"
    if re.search(r"\bswitch\s*\($", text[: column - 1].rstrip() + ("(" if text[: column - 1].rstrip().endswith("switch") else "")) or re.search(r"\bswitch\s*\(\s*$", text[: column - 1]):
        return "the implicit default of a switch"
    first = line
    while first > 1 and lines[first - 2].rstrip().endswith("\\"):
        first -= 1
    if lines[first - 1].lstrip().startswith("#"):
        return "inside a macro's body"
    if re.search(r"\bfor\s*\([^;]*$", text[: column - 1]) or re.search(r"\bfor\s*\([^;]*:[^;]*\)", text):
        return "a range loop"
    return "other"


def main():
    clang = json.load(open(sys.argv[1]))["data"][0]["files"]
    ours = json.load(open(sys.argv[2]))
    root = pathlib.Path(sys.argv[3])
    verbose = "-v" in sys.argv
    total = collections.Counter()
    differ = []
    for file in ours:
        match = [f for f in clang if f["filename"].endswith("/" + file["path"])]
        if not match:
            total["file absent in Clang"] += 1
            total["statements in absent files"] += len(file["statements"])
            continue
        entry = match[0]
        lines = (root / file["path"]).read_text(errors="replace").split("\n")
        at = segments_at(entry["segments"])
        for kind in ("statements", "functions"):
            for s in file[kind]:
                count = at(s["line"], s["column"])
                if count is None:
                    total[f"{kind}: not compiled for Clang, ours {'hit' if s['covered'] else 'not hit'}"] += 1
                    if s["covered"]:
                        differ.append((kind, file["path"], s["line"], s["column"], "Clang none", "ours hit"))
                    continue
                same = (count > 0) == s["covered"]
                total[f"{kind}: {'same' if same else 'differ'}"] += 1
                if not same:
                    differ.append((kind, file["path"], s["line"], s["column"], f"Clang {count}", f"ours {s['covered']}"))
        branches = {}
        for b in entry.get("branches", []):
            key = (b[0], b[1], b[2], b[3])
            old = branches.get(key, (0, 0))
            branches[key] = (old[0] + b[4], old[1] + b[5])
        mine = {(b["line"], b["column"], b["end_line"], b["end_column"]): b for b in file["branches"]}
        for key, b in mine.items():
            if key not in branches:
                total["branches: only ours" + (" (hit)" if b["yes"] or b["no"] else "")] += 1
                if b["yes"] or b["no"]:
                    differ.append(("branches", file["path"], *key[:2], "Clang none", f"ours {b['yes']}/{b['no']}"))
                continue
            yes, no = branches[key]
            same = (yes > 0) == b["yes"] and (no > 0) == b["no"]
            total[f"branches: {'same' if same else 'differ'}"] += 1
            if not same:
                differ.append(("branches", file["path"], *key[:2], f"Clang {yes}/{no}", f"ours {b['yes']}/{b['no']}"))
        for key in branches:
            if key not in mine:
                kind = shape(lines, *key[:2])
                total[f"branches: only Clang, {kind}"] += 1
                if kind == "other":
                    differ.append(("branches", file["path"], *key[:2], f"Clang {branches[key]}", "ours none"))
        records = {}
        for r in entry.get("mcdc_records", []):
            key = (r[0], r[1], r[2], r[3])
            covered = next(x for x in r if isinstance(x, list) and all(isinstance(y, bool) for y in x))
            old = records.get(key)
            records[key] = [a or b for a, b in zip(old, covered)] if old else covered
        mine = {(m["line"], m["column"], m["end_line"], m["end_column"]): m for m in file["mcdc"]}
        for key, m in mine.items():
            if key not in records:
                total["mcdc: only ours"] += 1
                continue
            same = list(records[key]) == list(m["conditions"])
            total[f"mcdc: {'same' if same else 'differ'}"] += 1
            if not same:
                differ.append(("mcdc", file["path"], *key[:2], f"Clang {records[key]}", f"ours {m['conditions']}"))
        for key in records:
            if key not in mine:
                total["mcdc: only Clang"] += 1
                differ.append(("mcdc", file["path"], *key[:2], "Clang", "ours none"))
    for name, count in sorted(total.items()):
        print(f"  {name}: {count}")
    if verbose:
        for row in differ[:200]:
            print("   ", *row)


main()
