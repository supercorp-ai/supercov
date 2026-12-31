"""Match each change at most once and compare both timed runs with Stryker.NET."""
import json
import re
from collections import Counter, defaultdict
from xml.etree import ElementTree

COMMENT = "// Stryker disable once all : copied by a source generator"


def stryker_rows(file, entry, annotated):
    """Stryker.NET reports lines in the copy with our extra comments."""
    text = entry["source"].removeprefix("\ufeff")
    added = set()
    if annotated:
        added = {n for n, line in enumerate(text.split("\n"), 1) if line.strip() == COMMENT}

    def position(where):
        line = where["line"]
        if line in added:
            raise ValueError(f"mutation on a benchmark comment at {file}:{line}")
        return line - sum(mark < line for mark in added), where["column"]

    for mutant in entry["mutants"]:
        at = mutant["location"]
        start, end = at["start"], at["end"]
        place = (file, *position(start), *position(end))
        raw = (file, start["line"], start["column"], end["line"], end["column"])
        left, right = offsets(text, raw)
        yield place, text[left:right], mutant["replacement"], mutant["status"], mutant["mutatorName"]


def offsets(text, place):
    """Roslyn's columns count UTF-16 code units, excluding a leading BOM."""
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
    return start, end


def edited(source, place, original, code):
    """Check the replay clone before changing it, retaining its BOM and line endings."""
    bom = b"\xef\xbb\xbf" if source.startswith(b"\xef\xbb\xbf") else b""
    text = source[len(bom):].decode()
    start, end = offsets(text, place)
    if text[start:end] != original:
        raise ValueError(f"source differs at {place}")
    return bom + (text[:start] + code + text[end:]).encode()


def trx_cases(report):
    """Include explicit NUnit cases, which VSTest can omit from its console totals."""
    entries = ElementTree.parse(report).findall("./{*}Results/{*}UnitTestResult")
    cases = Counter()
    statuses = Counter()
    for entry in entries:
        fields = entry.attrib
        status = fields["outcome"]
        if status not in ("Passed", "Failed", "NotExecuted"):
            raise ValueError(f"unresolved VSTest outcome {status}")
        cases[fields["testId"], fields["testName"], status == "NotExecuted"] += 1
        statuses[status] += 1
    if not cases:
        raise ValueError("empty VSTest report")
    return cases, statuses


def replay(command, output, expected, report=None, control=None):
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
    if report is not None:
        if not vstest:
            raise ValueError("expected a VSTest summary for a TRX report")
        cases, statuses = trx_cases(report)
        if control is not None and cases != control:
            raise ValueError("VSTest ran different cases or skipped different tests")
        if (failed != statuses["Failed"] or passed != statuses["Passed"]
                or skipped > statuses["NotExecuted"] or failed + passed + skipped != total):
            raise ValueError("VSTest summary contradicts the test results")
        skipped = statuses["NotExecuted"]
        total = sum(statuses.values())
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


def in_directory(listed, prefix):
    """Select the whole source directory before testing, including uncovered changes."""
    rows = [r for r in map(json.loads, listed.splitlines()) if r["file"].startswith(prefix)]
    if not rows:
        raise ValueError(f"no mutants under {prefix}")
    files = sorted({row["file"] for row in rows})
    ids = {row["id"] for row in rows}
    if len(ids) != len(rows):
        raise ValueError(f"duplicate mutant under {prefix}")
    return files, ids


def selected_results(listed, prefix, expected):
    """Require a result for each requested change before comparing with the other tool."""
    lines = []
    for line in listed.splitlines():
        row = json.loads(line)
        if row["file"].startswith(prefix):
            if not (row.get("strong") or {}).get("status"):
                raise ValueError(f"missing result for {row['id']}")
            lines.append(line)
    found = b"\n".join(lines) + b"\n"
    if verdicts(found).keys() != expected:
        raise ValueError("the selection changed during mutation testing")
    return found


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


def compare(first, again, theirs, edits):
    """Join by full source edit. Do not infer identity from an operator or a display label."""
    if first.keys() != again.keys():
        raise ValueError("the mutants changed between rounds")
    missing = first.keys() - edits.keys()
    if missing:
        raise ValueError(f"missing compiler edits for {sorted(missing)[:3]}")

    here = defaultdict(list)
    for key in first:
        found = re.fullmatch(r"(.*?):(\d+):(\d+)-(\d+):(\d+):[^:]*:.*", key, re.S)
        if not found:
            raise ValueError(f"invalid C# mutant id {key}")
        file, *span = found.groups()
        place = (file, *map(int, span))
        for original, code in edits[key]:
            here[place, original, code].append(key)

    there = defaultdict(dict)
    for place, original, code, status, mutator in theirs:
        if status == "Ignored":
            continue
        candidates = there[place, original, code]
        if mutator in candidates:
            raise ValueError(f"duplicate Stryker.NET change at {place}")
        candidates[mutator] = status

    pairs = []
    ambiguous = 0
    for change, keys in here.items():
        others = there.get(change)
        if not others:
            continue
        # Different preprocessor symbols can change a replacement without
        # changing the span or label. No build may claim such a pairing.
        if len(keys) != 1 or len(edits[keys[0]]) != 1 or len(others) != 1:
            ambiguous += 1
            continue
        key, = keys
        (name, status), = others.items()
        place, original, code = change
        pairs.append(dict(id=key, place=place, original=original, replacement=code,
                          first=first[key], again=again[key], stryker=status, strykerMutator=name))

    disputes = {}
    counts = []
    for label in ("first", "again"):
        same = judged = 0
        skipped = Counter()
        for row in pairs:
            ours, other = row[label], row["stryker"]
            if ours not in ("killed", "survived") or other not in ("Killed", "Survived"):
                skipped[ours, other] += 1
                continue
            judged += 1
            if ours == other.lower():
                same += 1
            else:
                disputes.setdefault(row["id"], {})[label] = ours
        if not judged:
            raise ValueError(f"no shared verdicts in {label} run")
        counts.append({"judgedByBoth": judged, "same": same, "inconclusive": [
            {"supercov": a, "stryker": b, "count": n} for (a, b), n in sorted(skipped.items())
        ]})
    replay_once = [dict(row, disagreedIn=disputes[row["id"]]) for row in pairs if row["id"] in disputes]
    return counts, pairs, ambiguous, replay_once
