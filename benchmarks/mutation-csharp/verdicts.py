"""Match each change at most once and compare both timed runs with Stryker.NET."""
import json
import re
from collections import defaultdict

FOUND = {"killed", "timeout", "Killed", "Timeout"}
NOT_FOUND = {"survived", "no-coverage", "not-reached", "not-infected", "Survived", "NoCoverage"}
# Stryker.NET's names, by how they begin, as Supercov has them.
OPERATORS = [
    ("Arithmetic", "ArithmeticOperator"),
    ("Array init", "ArrayDeclaration"),
    ("Collection init", "ArrayDeclaration"),
    ("BitwiseNot", "UnaryOperator"),
    ("Bitwise", "BitwiseOperator"),
    ("Block", "BlockStatement"),
    ("Boolean", "BooleanLiteral"),
    ("LogicalNot", "BooleanLiteral"),
    ("Conditional", "ConditionalExpression"),
    ("Negate", "ConditionalExpression"),
    ("Equality", "EqualityOperator"),
    ("Linq", "MethodExpression"),
    ("Logical", "LogicalOperator"),
    ("Null coal", "CoalesceOperator"),
    ("Object init", "ObjectLiteral"),
    ("Remove checked", "CheckedExpression"),
    ("Statement", "Statement"),
    ("String", "StringLiteral"),
    ("Unary", "UnaryOperator"),
    ("Post", "UpdateOperator"),
    ("Pre", "UpdateOperator"),
]

COMMENT = "// Stryker disable once all : copied by a source generator"


def stryker_rows(file, entry, annotated):
    """Stryker.NET reports lines in the copy with our extra comments."""
    added = set()
    if annotated:
        added = {n for n, line in enumerate(entry["source"].split("\n"), 1) if line.strip() == COMMENT}

    def position(where):
        line = where["line"]
        if line in added:
            raise ValueError(f"mutation on a benchmark comment at {file}:{line}")
        return line - sum(mark < line for mark in added), where["column"]

    for mutant in entry["mutants"]:
        at = mutant["location"]
        place = (file, *position(at["start"]), *position(at["end"]))
        yield place, mutant["mutatorName"], mutant["replacement"], mutant["status"]


def edited(source, place, code):
    """Roslyn's columns count UTF-16 code units. Keep the original BOM and line endings."""
    bom = b"\xef\xbb\xbf" if source.startswith(b"\xef\xbb\xbf") else b""
    text = source[len(bom):].decode()
    lines = text.split("\n")

    def index(line, column):
        if not 1 <= line <= len(lines) or column < 1:
            raise ValueError(f"bad position in {place}")
        units = lines[line - 1].removesuffix("\r").encode("utf-16-le")
        end = 2 * (column - 1)
        if end > len(units):
            raise ValueError(f"bad column in {place}")
        return sum(len(s) + 1 for s in lines[:line - 1]) + len(units[:end].decode("utf-16-le"))

    _, line, column, end_line, end_column = place
    start, end = index(line, column), index(end_line, end_column)
    if start >= end:
        raise ValueError(f"empty or reversed change at {place}")
    return bom + (text[:start] + code + text[end:]).encode()


def replay(command, output, expected):
    """Distinguish a failing test from a failed build or a lost test host."""
    text = re.sub(r"\x1b\[[0-9;]*m", "", output.decode(errors="replace"))
    if command != 0 and re.search(r"\berror CS\d+\b", text):
        return "does not compile"
    vstest = re.findall(r"(?m)^(?:Passed|Failed)!\s+- Failed:\s*(\d+), Passed:\s*(\d+), "
                        r"Skipped:\s*(\d+), Total:\s*(\d+)", text)
    mtp = re.findall(r"(?m)^Test run summary: (?:Passed|Failed)!\s+total:\s*(\d+)\s+failed:\s*(\d+)"
                     r"\s+succeeded:\s*(\d+)\s+skipped:\s*(\d+)", text)
    counts = [*vstest, *((f, p, s, t) for t, f, p, s in mtp)]
    if len(counts) != 1:
        raise ValueError(f"expected a single test summary, got {len(counts)}: {text[-400:]}")
    failed, passed, skipped, total = map(int, counts[0])
    if (failed + passed + skipped != total or failed + passed != expected["passed"]
            or skipped != expected["skipped"] or bool(failed) != bool(command)):
        raise ValueError(f"unexpected plain test result for exit {command}: {counts[0]}, expected {expected}")
    return "killed" if failed else "survived"


def test_counts(runs, report):
    """Test cases in Supercov and test IDs discovered by Stryker.NET need not be one-to-one."""
    first, again = runs
    if first != again:
        raise ValueError(f"Supercov test outcomes changed between rounds: {first} and {again}")
    if first["passed"] < 1 or any(first[name] != 0 for name in
                                  ("failed", "flaky", "unknown", "unstarted", "interrupted", "timedOut")):
        raise ValueError(f"unsuccessful Supercov test run: {first}")
    found = {test["id"] for source in report["testFiles"].values() for test in source["tests"]}
    if not found:
        raise ValueError("Stryker.NET discovered no tests")
    return {"supercov": first, "strykerTestIds": len(found)}


def verdicts(listed):
    rows = {}
    for mutant in map(json.loads, listed.splitlines()):
        key = mutant["id"]
        if key in rows:
            raise ValueError(f"duplicate mutant {key}")
        rows[key] = (mutant.get("strong") or mutant)["status"]
    if not rows:
        raise ValueError("no mutants")
    return rows


def operator(theirs):
    if "AssignmentExpression to" in theirs:
        return "AssignmentOperator"
    return next((ours for begins, ours in OPERATORS if theirs.startswith(begins)), theirs)


def is_same(ours, theirs):
    """Whether two mutants of one place and operator are one: `ours` is a
    replacement's short name, `theirs` a mutator and the code it puts there."""
    mutator, code = theirs
    if mutator.startswith("Conditional ("):
        return f"({ours})" in mutator
    if mutator.startswith("Negate"):
        return ours == "negated"
    return f" {ours} " in code


def joined(ours, theirs):
    there = defaultdict(list)
    seen = set()
    for place, mutator, code, status in theirs:
        if status != "Ignored":
            if (place, mutator, code) in seen:
                raise ValueError(f"duplicate Stryker.NET change at {place}")
            seen.add((place, mutator, code))
            there[(place, operator(mutator))].append((mutator, code, status))
    here = defaultdict(list)
    for id, status in ours:
        found = re.fullmatch(r"(.*?):(\d+):(\d+)-(\d+):(\d+):([^:]*):(.*)", id, re.S)
        file, *place, kind, new = found.groups()
        kind = "Statement" if kind in ("CallExpression", "JumpStatement") else kind
        here[((file, *map(int, place)), kind)].append((new, status))
    matched = set()
    for key, mutants in here.items():
        others = there.get(key, [])
        for new, status in mutants:
            is_alone = len(mutants) == len(others) == 1
            pairs = others if is_alone else [other for other in others if is_same(new, other[:2])]
            if len(pairs) == 1:
                other = key, pairs[0][:2]
                if other in matched:
                    raise ValueError(f"ambiguous match at {key}")
                matched.add(other)
                yield key, new, status, pairs[0]



def compare(first, again, theirs):
    if first.keys() != again.keys():
        raise ValueError("the mutants changed between rounds")
    disputes = {}
    counts = []
    for label, rows in (("first", first), ("again", again)):
        pairs = [pair for pair in joined(rows.items(), theirs) if {pair[2], pair[3][2]} <= FOUND | NOT_FOUND]
        if not pairs:
            raise ValueError(f"no shared verdicts in {label} run")
        same = 0
        for key, new, status, other in pairs:
            if (status in FOUND) == (other[2] in FOUND):
                same += 1
            else:
                rounds = disputes.setdefault((key, new, other), {})
                rounds[label] = status
        counts.append({"judgedByBoth": len(pairs), "same": same})
    return counts, disputes
