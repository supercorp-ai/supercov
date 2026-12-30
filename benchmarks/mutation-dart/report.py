"""Rebuild one runner's Markdown summary and detailed comparison from its artifacts."""

from collections import Counter
import json
import math
import re
from pathlib import Path
import sys

OPERATORS = {
    "logical": "LogicalOperator", "equality": "EqualityOperator", "relational": "EqualityOperator",
    "arithmetic": "ArithmeticOperator", "incdec": "UpdateOperator", "number-literal": "NumberLiteral",
    "bool-literal": "BooleanLiteral", "remove-not": "BooleanLiteral", "unary-minus": "UnaryOperator",
    "null-coalesce": "NullCoalescing", "return-value": "ReturnValue", "negate-condition": "NegatedCondition",
    "void-call": "CallExpression", "remove-assignment": "RemovedAssignment",
}


def replacement(row):
    op = row["operator"]
    if op in ("remove-not", "unary-minus", "void-call", "remove-assignment"):
        return "removed"
    if op == "null-coalesce":
        return "right side"
    if op == "negate-condition":
        return "negated"
    if op == "return-value":
        target = row["description"].rpartition(" → return ")[2]
        return "negated" if target.startswith("!(") else target
    return row["description"].rpartition(" → ")[2]


def matches(reference, candidate):
    if (reference["file"] != candidate["file"]
            or OPERATORS.get(reference["operator"]) != candidate["mutator"]
            or reference["original"] != candidate["original"]):
        return False
    expected = replacement(reference)
    actual = candidate["id"].rsplit(":", 1)[-1]
    if expected != actual:
        # mutant prints small hexadecimal integer replacements in decimal.
        if (reference["operator"] != "number-literal"
                or not re.fullmatch(r"0[xX][a-fA-F0-9]{1,8}", actual)
                or str(int(actual, 16)) != expected):
            return False
    # mutant points at a binary operator. Supercov names the expression
    # containing it. Demand the same original text and a position inside it.
    start, end = candidate["span"]["start"], candidate["span"]["end"]
    point = [reference["line"], reference["column"]]
    if reference["operator"] in ("logical", "arithmetic", "equality", "relational", "null-coalesce"):
        if not start <= point < end:
            return False
    elif point != start:
        return False
    return True


def decision(status):
    if status in ("killed", "killedByGolden", "timeout"):
        return True
    if status in ("survived", "noCoverage", "noTests", "no-coverage"):
        return False
    return None


def compare(reference, candidate):
    """Only join a change with one match in both directions."""
    links = [[i for i, row in enumerate(candidate) if matches(ref, row)] for ref in reference]
    uses = Counter(i for indexes in links for i in indexes)
    pairs, unpaired, used = [], [], set()
    for ref, indexes in zip(reference, links):
        if len(indexes) != 1 or uses[indexes[0]] != 1:
            unpaired.append(ref)
            continue
        i = indexes[0]
        used.add(i)
        row = candidate[i]
        a, b = ref["status"], row["strong"]["status"]
        verdict = "undecided" if None in (decision(a), decision(b)) else "agree" if decision(a) == decision(b) else "different"
        pairs.append({"id": row["id"], "mutant": a, "supercov": b, "verdict": verdict})
    return {"pairs": pairs, "mutantOnly": unpaired, "supercovOnly": [row for i, row in enumerate(candidate) if i not in used]}


def rows(path):
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


def read_stage(out, stage, times):
    by_tool = {row["tool"]: row for row in times if row["stage"] == stage}
    a, b = by_tool["mutant"], by_tool["supercov"]
    if a["file"] != b["file"] or bool(a["file"]) != (stage == "edit"):
        raise ValueError("different source scopes")
    report, = (out / f"{stage}-mutant").glob("*.json")
    rival = json.loads(report.read_text())
    reference = rival["mutants"]
    summary = json.loads((out / f"{stage}-supercov.stdout").read_text())["summary"]
    # A --file pass exports the whole plan, including untouched files.
    candidate = [m for m in rows(out / f"{stage}-supercov.jsonl") if not b["file"] or m["file"] == b["file"]]
    if (not reference or rival["summary"]["total"] != len(reference)
            or any(m["status"] == "pending" or (a["file"] and m["file"] != a["file"]) for m in reference)):
        raise ValueError("incomplete or out-of-scope mutant report")
    # The outer command's status is in times.jsonl. commandExitCode inside
    # a strong pass belongs to the test process and can reflect a kill.
    if (not candidate or summary["error"] or any(summary["notRun"].values())
            or summary["mutants"] != len(candidate) or any(not m["strong"] for m in candidate)
            or len({m["id"] for m in candidate}) != len(candidate)):
        raise ValueError("incomplete Supercov strong pass")
    compared = compare(reference, candidate)
    counts = Counter(pair["verdict"] for pair in compared["pairs"])
    if not counts["agree"] + counts["different"]:
        raise ValueError("no common decisions")
    # Keep both raw spellings in the saved pairs.
    names = {"noCoverage": "no-coverage"}
    other_status = sum(p["verdict"] == "agree" and names.get(p["mutant"], p["mutant"]) != p["supercov"]
                       for p in compared["pairs"])
    (out / f"{stage}-comparison.json").write_text(json.dumps(compared, indent=2) + "\n")
    return (f"| {stage} | {a['seconds']:.2f} s | {b['seconds']:.2f} s | {a['seconds']/b['seconds']:.2f}× "
            f"| {len(reference)} | {len(candidate)} | {counts['agree'] - other_status} | {other_status} | {counts['different']} | {counts['undecided']} "
            f"| {len(compared['mutantOnly'])} / {len(compared['supercovOnly'])} |")


def report(out):
    times = rows(out / "times.jsonl")
    expected = {(stage, tool) for stage in ("clean", "edit") for tool in ("mutant", "supercov")}
    if (len(times) != 4 or len({(r["project"], r["commit"]) for r in times}) != 1
            or any(r["exitCode"] != 0 or not math.isfinite(r["seconds"]) or r["seconds"] <= 0 for r in times)
            or {(r["stage"], r["tool"]) for r in times} != expected):
        raise ValueError("missing, failed or mismatched runs")
    lines = [read_stage(out, stage, times) for stage in ("clean", "edit")]
    print(f"### {times[0]['project']} at {times[0]['commit']}\n")
    print("Elapsed time includes each tool’s own mutants and Supercov’s measured test run. Speed is mutant time divided by Supercov time. "
          "The edit reruns one source file. Kills and timeouts both count as detected. The table treats noCoverage and no-coverage as the same status. Other statuses with the same detection result are separate. Invalid and unviable pairs are undecided. "
          "The comparison JSON files include all unmatched changes and each paired verdict.\n")
    print("| Run | mutant | Supercov | Speed | mutant count | Supercov count | Same status | Same result, other status | Differ | Undecided | Unmatched (mutant / Supercov) |")
    print("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
    print(*lines, sep="\n")


if __name__ == "__main__":
    report(Path(sys.argv[1]))
