"""Every conditional jump of the run: which ways it went, by the prototype and by Xdebug.

    compare_branches.py <results> <source directory> <jumps.json>
"""
import collections
import glob
import json
import re
import sys

import compare_lines as lines

where, prefix = sys.argv[1], sys.argv[2]
jumps = json.load(open(sys.argv[3]))
manifest = {file[len(prefix) + 1:]: found for file, found in lines.manifest.items()}

# 1. The opcodes, by file and function.
JUMP = {"JMPZ", "JMPNZ", "JMPZ_EX", "JMPNZ_EX", "FE_RESET_R", "FE_RESET_RW", "FE_FETCH_R", "FE_FETCH_RW"}
# What else ends a branch in two ways: PHP machinery without a choice in the source.
OTHER = {"JMP_FRAMELESS", "CATCH", "ASSERT_CHECK", "SWITCH_LONG", "SWITCH_STRING", "MATCH", "FAST_CALL", "JMP_NULL", "JMP_SET", "COALESCE", "BIND_INIT_STATIC_OR_JMP"}
functions = collections.defaultdict(list)  # file -> [{name, line, end, ops}]
file = current = None
for text in open(f"{where}/opcodes.txt", errors="replace"):
    text = text.rstrip("\n")
    if text.startswith("FILE "):
        file, current = text[5:], None
    elif match := re.match(r"     ; (/.*):(\d+)-(\d+)$", text):
        current.update(line=int(match[2]), end=int(match[3]))
    elif re.match(r"\S.*:$", text) and not re.match(r"(LIVE RANGES|EXCEPTION TABLE|DYNAMIC FUNCTION DEFS|DYNAMIC FUNCTION)", text):
        current = {"name": text[:-1], "ops": {}}
        functions[file].append(current)
    elif match := re.match(r"(\d{4}) (?:[A-Z]+\d+(?:\(\$[^)]*\))? = )?([A-Z_0-9]+)\b(.*)$", text):
        current["ops"][int(match[1])] = (match[2], match[3])

# 2. Xdebug's branches. Processes can number the same function differently, so
# they are kept apart: file -> function -> one {op_end: {out: hit}} a process.
xdebug = collections.defaultdict(lambda: collections.defaultdict(list))
for path in glob.glob(f"{where}/xdebug-branches/*.jsonl"):
    for record in open(path):
        for name, data in json.loads(record)["1"].items():
            for function, branches in data["functions"].items():
                table = {}
                for branch in branches["branches"].values():
                    table[branch["op_end"]] = {int(way): branch["out_hit"][way] for way in branch["out"]}
                xdebug[name][re.sub(r"\{trait-method:.*", "", function).replace("->", "::")].append(table)

every = set().union(*lines.ours().values())


def outcome(name, site):
    """The ways a jump went by our numbers: {way: hit}; way 0 falls through."""
    found = manifest[name]
    if site["kind"] == "foreach":
        for branch in found["branches"]:
            if branch["kind"] == "foreach" and branch["line"] == site["line"]:
                return {0: any(k in every for k in branch["outcomes"]["entered"]), 1: any(k in every for k in branch["outcomes"]["empty"])}
    if site["kind"] in ("case", "arm"):
        kind = "switch" if site["kind"] == "case" else "match"
        for branch in found["branches"]:
            if branch["kind"] == kind and branch["line"] == site["line"] and site["case"] in branch["outcomes"]:
                labels = list(branch["outcomes"])
                at = labels.index(site["case"])
                hit = [any(k in every for k in branch["outcomes"][label]) for label in labels]
                return {0: any(hit[at + 1:]) or any(h for l, h in zip(labels, hit) if l == "default"), 1: hit[at]}
    decisions = [d for d in found["decisions"] if d["offset"] == site["offset"]]
    if site["kind"] == "outcome":
        decision = [d for d in decisions if d["kind"] != "value"][0]
        held = any(k in every for k in decision["true"])
        not_held = any(k in every for k in decision["false"])
        return {0: held, 1: not_held} if site["op"] == "JMPZ" else {0: not_held, 1: held}
    decision = max(decisions, key=lambda d: len(d["conditions"]))
    hit = [v[0] for v in decision["vectors"] if v[2] in every]
    left = [v for v in hit if any(v[i] != "-" for i in site["left"])]
    return {0: any(v[site["right"]] != "-" for v in left), 1: any(v[site["right"]] == "-" for v in left)}


totals = collections.Counter()
extra = collections.Counter()
for name, listed in sorted(jumps.items()):
    dumped = functions[name]
    for function in listed:
        if function["name"] == "{main}":
            candidates = [f for f in dumped if f["name"] == "$_main"]
        else:
            last = function["name"].lower()
            candidates = [f for f in dumped if f["line"] == function["line"] and f["end"] == function["end"]
                          and (f["name"].lower().split("::")[-1] == last or last == "{closure}" and "{closure" in f["name"])]
        if len(candidates) != 1:
            totals["functions not matched by name and lines"] += 1
            print("no function", name, function["name"], function["line"], function["end"], [c["name"] for c in candidates][:3])
            continue
        ops = candidates[0]["ops"]
        # A call like `min(…)` inside a namespace is compiled twice, arguments and
        # all: as a call of the namespace's own function, and as the built-in one.
        copies = set()
        for number, (op, rest) in ops.items():
            if op == "JMP_FRAMELESS":
                copies.update(range(number + 1, int(rest.split()[-1])))
        actual = [(number, op) for number, (op, _) in sorted(ops.items()) if op in JUMP and number not in copies]
        expected = function["sites"]
        plain = lambda jumps: [re.sub("_RW?$", "", op) if op.startswith("FE") else op for _, op in jumps]
        endless = set()
        if plain(actual) != [s["op"] for s in expected]:
            # `for (;;)` jumps back on a constant, with no condition in the source.
            endless = {number for number, op in actual if op == "JMPNZ" and ops[number][1].strip().startswith("bool(true)")}
            actual = [e for e in actual if e[0] not in endless]
        if plain(actual) != [s["op"] for s in expected]:
            totals["functions whose jumps do not line up"] += 1
            print("  jumps differ:", name, function["name"], function["line"], len(actual), len(expected), [op for _, op in actual][:12], [s["op"] for s in expected][:12])
            continue
        totals["functions"] += 1
        key = candidates[0]["name"]
        if key == "$_main":
            key = "{main}"
        tables = xdebug[name].get(key) or (xdebug[name].get(f"{{closure:{sys.argv[4]}/{name}:{function['line']}-{function['end']}}}") if "{closure" in key else None)
        if not tables:
            totals["functions Xdebug does not list"] += 1
            if any(any(outcome(name, s).values()) for s in expected if s["kind"] not in ("reset", "isset")):
                print("  not listed by Xdebug but run:", name, key)
            continue
        # The numbers can also be off by a constant the dump did not fold, so
        # two-way branches are taken in order. The dump says what each one is.
        ending = [(number, op) for number, (op, _) in sorted(ops.items()) if op in JUMP or op in OTHER]
        shown = [e for e in ending if e[1] not in ("JMP_NULL", "JMP_SET", "COALESCE", "FAST_CALL", "BIND_INIT_STATIC_OR_JMP", "ASSERT_CHECK")]
        ending = [e for e in ending if e[1] not in ("JMP_NULL", "JMP_SET", "COALESCE", "BIND_INIT_STATIC_OR_JMP", "ASSERT_CHECK")]
        by_number = collections.defaultdict(lambda: collections.defaultdict(int))
        kept = []
        for table in tables:
            two_way = [edges for number, edges in sorted(table.items()) if len(edges) > 1]
            for skip in ((), ("CATCH",), ("JMP_FRAMELESS",), ("CATCH", "JMP_FRAMELESS"), ("+",), ("+", "CATCH")):
                # A `finally` is a two-way branch only where Xdebug follows both ways.
                kept = [e for e in (ending if "+" in skip else shown) if e[1] not in skip]
                if len(kept) == len(two_way):
                    break
            else:
                # Code after a `return` that `finally` follows is compiled but never listed.
                numbers = {number for number, edges in table.items() if len(edges) > 1}
                kept = [e for e in ending if e[0] in numbers]
            if len(kept) != len(two_way):
                totals["functions with other branches than the dump"] += 1
                print("  branches differ:", name, function["name"], function["line"], len(two_way), len(shown), collections.Counter(op for _, op in shown))
                continue
            for (number, _), edges in zip(kept, two_way):
                for way, hit in edges.items():
                    by_number[number][way] |= hit
        if not by_number:
            continue
        previous = None
        for (number, op), site in zip(actual, expected):
            edges = by_number[number]
            if site["kind"] == "reset":
                previous = edges
                continue
            if site["kind"] == "isset":
                extra["isset of several"] += 2
                continue
            mine = outcome(name, site)
            if site["kind"] == "foreach":
                # An empty array leaves by the first fetch, an empty iterator by the reset.
                totals[("foreach entered", "same" if mine[0] == (edges[0] > 0) else "DIFFERS")] += 1
                can, must = previous[1] or edges[1], previous[1] or (edges[1] and not edges[0])
                fine = (not mine[1] or can) and (mine[1] or not must)
                totals[("foreach empty", "consistent" if fine else "DIFFERS")] += 1
                if not fine or mine[0] != (edges[0] > 0):
                    print("  differs:", name, site["line"], "foreach ours", mine, "Xdebug", previous, edges)
                continue
            for way in (0, 1):
                a, b = bool(mine[way]), edges[way] > 0
                totals[(site["kind"], "both" if a and b else "neither" if not a and not b else "only ours" if a else "only Xdebug")] += 1
                if a != b:
                    print("  differs:", name, site["line"], site["kind"], op, number, "way", way, "ours", a, "Xdebug", b, ops[number][1])
        for number, op in kept:
            if number in endless:
                extra["the constant of an endless loop"] += len(by_number[number])
            elif op in OTHER:
                extra[op] += len(by_number[number])
            elif number in copies:
                extra["in the unused copy of a call"] += len(by_number[number])
                if any(by_number[number].values()):
                    print("  the copy ran:", name, function["name"], number, op)
print("edges Xdebug counts that no source-level branch stands for:", dict(extra))
for key, count in sorted(totals.items(), key=str):
    print(f"{count:6} {key if isinstance(key, str) else ' '.join(key)}")
