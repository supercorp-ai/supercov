"""The lines each test executed, by the prototype and by Xdebug."""
import collections
import glob
import json
import re
import struct
import sys

where = sys.argv[1]
manifest = json.load(open(f"{where}/manifest.json"))
prefix = sys.argv[2]
NONE = 0xFFFFFFFF


def ours():
    tests = collections.defaultdict(set)
    for path in glob.glob(f"{where}/ours/*.bin"):
        data = open(path, "rb").read()
        at = 0
        while at < len(data):
            test, count = struct.unpack_from("<II", data, at)
            tests[test].update(struct.unpack_from(f"<{count}I", data, at + 8))
            at += 8 + 4 * count
    return tests


def theirs():
    tests = collections.defaultdict(lambda: collections.defaultdict(set))
    for path in glob.glob(f"{where}/xdebug-lines/*.jsonl"):
        for line in open(path):
            record = json.loads(line)
            test, files = record["0"], record["1"]
            for file, lines in files.items():
                tests[test if test >= 0 else NONE][file].update(lines.values() if isinstance(lines, dict) else lines)
    return tests


def lines_beside_cases(manifest):
    """Lines that hold a `case` and a statement: its comparison runs without it."""
    found = collections.defaultdict(set)
    for file, points in manifest.items():
        for branch in points["branches"]:
            for label in branch["outcomes"] if branch["kind"] == "switch" else ():
                if match := re.match(r"case (\d+)#", label):
                    found[file[len(prefix) + 1:]].add(int(match[1]))
    return found


def closing_jumps():
    """Lines where a run of opcodes is only the jump that ends a block or a loop."""
    ops, function = collections.defaultdict(dict), None
    try:
        dump = open(f"{where}/opcodes.txt", errors="replace")
    except FileNotFoundError:
        return collections.defaultdict(set)
    for text in dump:
        if text.startswith("FILE "):
            file, function = text[5:].strip(), None
        elif re.match(r"\S.*:$", text) and not re.match(r"(LIVE RANGES|EXCEPTION TABLE|DYNAMIC FUNCTION)", text):
            function = text.strip()[:-1]
        elif (match := re.match(r"(\d{4}) (.*)$", text)) and function:
            ops[file, function.lower()][int(match[1])] = match[2]
    lines = collections.defaultdict(set)
    for path in glob.glob(f"{where}/xdebug-branches/*.jsonl"):
        for record in open(path):
            for file, data in json.loads(record)["1"].items():
                for function, branches in data["functions"].items():
                    code = ops.get((file, re.sub(r"\{trait-method:.*", "", function).replace("->", "::").lower()))
                    for branch in branches["branches"].values() if code else ():
                        if branch["line_start"] == branch["line_end"] and branch["hit"] and all(
                                re.match(r"EXT_STMT|JMP \d|JMPNZ bool\(true\)|NOP", code.get(n, "")) for n in range(branch["op_start"], branch["op_end"] + 1)):
                            lines[file].add(branch["line_start"])
    return lines


if __name__ == "__main__":
    mine, xdebug = ours(), theirs()
    names = json.load(open(f"{where}/ours/tests.json"))["tests"]
    names2 = json.load(open(f"{where}/xdebug-lines/tests.json"))["tests"]
    # A data set can be named by a path, and ours ran in a copy of the project.
    plain = lambda tests: {k: v.replace("runner/copy/", "runner/work/") for k, v in tests.items()}
    assert plain(names) == plain(names2), "the two runs number the tests differently"
    print(len(names), "tests;", len(mine), "with hits in ours,", len(xdebug), "in Xdebug's")
    starts = {}  # file -> line -> statements starting there
    for file, found in manifest.items():
        lines = collections.defaultdict(list)
        for statement in found["statements"]:
            lines[statement["line"]].append(statement)
        starts[file[len(prefix) + 1:]] = lines
    same = 0
    only_ours, only_xdebug = collections.Counter(), collections.Counter()
    example = {}
    other = collections.Counter()
    total = 0
    for test in sorted(set(mine) | set(xdebug)):
        hits = mine.get(test, set())
        for file, lines in starts.items():
            executed = xdebug.get(test, {}).get(file, set())
            for line, statements in lines.items():
                a = any(key in hits for statement in statements for key in statement["keys"])
                b = line in executed
                total += a or b
                if a and b:
                    same += 1
                elif a:
                    only_ours[(file, line)] += 1
                    example.setdefault((file, line), test)
                elif b:
                    only_xdebug[(file, line)] += 1
                    example.setdefault((file, line), test)
            for line in executed - set(lines):
                other[(file, line)] += 1
    print(f"line hits per test, both: {same}; only ours: {sum(only_ours.values())} at {len(only_ours)} lines; "
          f"only Xdebug: {sum(only_xdebug.values())} at {len(only_xdebug)} lines")
    beside_case, closing = lines_beside_cases(manifest), closing_jumps()
    for label, counter in (("ours", only_ours), ("Xdebug", only_xdebug)):
        reasons = collections.Counter()
        for (file, line), count in counter.items():
            statements = starts[file][line]
            kinds = {s["kind"] for s in statements}
            if label == "ours" and kinds == {"TryCatch"}:
                reasons["`try` alone on its line, which compiles to nothing"] += 1
                continue
            # PHP gives a statement the line of its first inner expression.
            end = max(s["end"] for s in statements)
            moved = all(
                any(line < other <= end for other in xdebug.get(test, {}).get(file, ()))
                for test, hits in mine.items() if any(k in hits for s in statements for k in s["keys"]))
            if label == "ours" and end > line and moved:
                reasons["statement over several lines, which Xdebug reports on a later line of it"] += 1
                continue
            if label == "Xdebug" and line in beside_case[file]:
                reasons["`case` on the same line, whose comparison ran and its statement did not"] += 1
                continue
            made = all(  # the statement around it ran in every such test, the function itself did not
                any(first < line <= s["end"] and any(k in hits for k in s["keys"]) for first, ss in starts[file].items() for s in ss)
                for test, hits in mine.items()
                if line in xdebug.get(test, {}).get(file, ()) and not any(k in hits for s in statements for k in s["keys"]))
            if label == "Xdebug" and kinds == {"ArrowBody"} and made:
                reasons["arrow function that was made there and not called"] += 1
                continue
            if label == "Xdebug" and line in closing[file]:
                reasons["jump that closes a block, which carries the line of the last statement inside"] += 1
                continue
            reasons["UNEXPLAINED"] += 1
            print(f"  unexplained, only {label}: {file}:{line} {kinds} in {count} tests, first {example[(file, line)]}")
        for reason, count in reasons.items():
            print(f"  only {label}, {count} lines: {reason}")
    # The run as a whole.
    every = set().union(*mine.values())
    lines = collections.defaultdict(set)
    for files in xdebug.values():
        for file, executed in files.items():
            lines[file] |= executed
    a = {(f, l) for f, ls in starts.items() for l, ss in ls.items() if any(k in every for s in ss for k in s["keys"])}
    b = {(f, l) for f, ls in starts.items() for l in ls if l in lines[f]}
    print(f"statement lines {sum(map(len, starts.values()))}, executed in the run: ours {len(a)}, Xdebug {len(b)}, both {len(a & b)}")

    # What did not run: Xdebug's executable lines, from its run with unused code on.
    executable = {}
    for path in glob.glob(f"{where}/xdebug-branches/*.jsonl"):
        for record in open(path):
            for file, data in json.loads(record)["1"].items():
                for line, value in data["lines"].items():
                    key = (file, int(line))
                    executable[key] = max(value, executable.get(key, -9))
    states = collections.Counter()
    for file, ls in starts.items():
        for line, statements in ls.items():
            hit = any(k in every for s in statements for k in s["keys"])
            states[("executed" if hit else "not executed", {1: "executed", -1: "not executed", -2: "dead code", None: "no opcode"}[executable.get((file, line))])] += 1
    print("  whole run, ours against Xdebug:", dict(states))
    for file, ls in starts.items():
        for line, statements in ls.items():
            hit = any(k in every for s in statements for k in s["keys"])
            state = executable.get((file, line))
            if (hit, state) not in ((True, 1), (False, -1)) and {s["kind"] for s in statements} != {"TryCatch"} and max(s["end"] for s in statements) == line:
                print("   ", file, line, [s["kind"] for s in statements], "hit" if hit else "not hit", state)
