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
