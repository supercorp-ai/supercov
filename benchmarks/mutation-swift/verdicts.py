"""Compare Swift mutations from the same timed round, at original source positions."""
import collections
import re


def original(added, line):
    """A line of the commented file as a line of the package's."""
    for before, number in enumerate(added):
        if number + before >= line:
            return line - before
    return line - len(added)


THEIRS = {"Killed": "killed", "Survived": "survived", "Timeout": "killed", "RuntimeError": "killed", "NoCoverage": "survived"}
OURS = {"killed": "killed", "survived": "survived", "timeout": "killed", "no-coverage": "survived"}


def replacement(row):
    """The ID preserves the exact source. The display text folds whitespace, even inside literals."""
    start, end = row["span"]["start"], row["span"]["end"]
    prefix = f'{row["file"]}:{start[0]}:{start[1]}-{end[0]}:{end[1]}:{row["mutator"]}:'
    if not row["id"].startswith(prefix):
        raise ValueError(f'unknown Swift mutation ID {row["id"]}')
    return row["id"][len(prefix):]


class Source:
    """Muter reports byte columns. Supercov reports UTF-16 code units."""

    def __init__(self, data):
        self.data = data
        self.lines = data.split(b"\n")
        self.starts = [0]
        for line in self.lines:
            self.starts.append(self.starts[-1] + len(line) + 1)

    def column(self, line, column):
        if not 1 <= line <= len(self.lines):
            raise ValueError("invalid Swift source line")
        text = self.lines[line - 1].decode().encode("utf-16-le")
        end = 2 * (column - 1)
        if not 0 <= end <= len(text):
            raise ValueError("invalid UTF-16 column")
        return len(text[:end].decode("utf-16-le").encode()) + 1

    def offset(self, line, column):
        if not 1 <= line <= len(self.lines) or not 1 <= column <= len(self.lines[line - 1]) + 1:
            raise ValueError("invalid Swift source position")
        return self.starts[line - 1] + column - 1

    def span(self, span):
        def at(line, column):
            return self.offset(line, self.column(line, column))
        return at(*span["start"]), at(*span["end"])


def authored(text, added):
    lines = text.split("\n")
    comments = {number + before for before, number in enumerate(added)}
    for line in comments:
        if not lines[line - 1].startswith("// muter:disable next-line "):
            raise ValueError("missing Muter exclusion")
    kept = (line for n, line in enumerate(lines, 1) if n not in comments)
    return Source("\n".join(kept).encode())


def check_change(source, row, muter, added):
    def at(place):
        return source.offset(original(added, place["line"]), place["column"])

    first, last = at(muter["location"]["start"]), at(muter["location"]["end"])
    begin, end = source.span(row["span"])
    data = source.data
    change = replacement(row)
    # Muter replaces the entire ternary. Supercov replaces just the two arms.
    if data[:first] + muter["replacement"].encode() + data[last:] != data[:begin] + change.encode() + data[end:]:
        raise ValueError(f'different edits at {row["id"]}')
    return dict(row, original=data[begin:end].decode(), replacement=change)


def indexed(report, rows, added):
    theirs, ours, sources = {}, {}, {}
    for name, file in report["files"].items():
        sources[name] = authored(file["source"], added.get(name, []))
        for one in file["mutants"]:
            if one["status"] != "Ignored":
                # Muter's range of a ternary begins where the whole expression does.
                place = one["location"]["end" if one["mutatorName"] == "SwapTernary" else "start"]
                key = (name, original(added.get(name, []), place["line"]), place["column"], one["mutatorName"])
                if key in theirs:
                    raise ValueError(f"duplicate Muter change at {key}")
                theirs[key] = one
    for row in rows:
        place = row["span"]["end" if row["mutator"] == "SwapTernary" else "start"]
        name = row["file"]
        line, column = place
        if name in sources:
            column = sources[name].column(line, column)
        key = (name, line, column, row["mutator"])
        if key in ours:
            raise ValueError(f"duplicate Supercov change at {key}")
        ours[key] = row
    return theirs, ours, sources


def shared_changes(report, rows, added):
    """Select by source edit alone. Muter can only disable a whole operator on a line."""
    theirs, ours, sources = indexed(report, rows, added)

    def group(key):
        name = key[0]
        line = theirs[key]["location"]["start"]["line"]
        return name, original(added.get(name, []), line), key[3]

    disable = {group(key) for key in theirs.keys() - ours.keys()}
    common = theirs.keys() & ours.keys()
    selected = {}
    for key in sorted(common):
        name = key[0]
        row = check_change(sources[name], ours[key], theirs[key], added.get(name, []))
        if group(key) not in disable:
            selected[row["id"]] = name
    if not selected:
        raise ValueError("no shared Swift changes can be selected")
    counts = {"muter": len(theirs), "supercov": len(ours), "common": len(common),
              "excluded with another edit on the same line": len(common) - len(selected)}
    return selected, disable, counts


def verify_sources(report, pristine, added):
    """Check the inputs behind Muter's ranges against the pinned checkout."""
    for name, text in pristine.items():
        file = report["files"].get(name)
        if file is None or authored(file["source"], added[name]).data != text.encode():
            raise ValueError(f"source differs from the Swift package for {name}")


def verify_shared(selected, rows, joined):
    """Both commands must judge exactly the chosen edits, including in the first round."""
    actual = {row["id"] for row in rows}
    if actual != selected.keys():
        raise ValueError(f"Supercov selection changed at {min(actual ^ selected.keys())}")
    if any(joined[key] != len(selected) for key in ("muter", "supercov", "joined")):
        raise ValueError("the tools ran different sets of Swift changes")
    if joined["no verdict of one"]:
        raise ValueError("missing verdict on a shared Swift change")


def join(report, rows, added):
    theirs, ours, sources = indexed(report, rows, added)
    both = sorted(set(theirs) & set(ours))
    differ, same, unjudged = [], 0, 0
    for key in both:
        name = key[0]
        row = check_change(sources[name], ours[key], theirs[key], added.get(name, []))
        status = theirs[key]["status"]
        one, other = THEIRS.get(status), OURS.get((row.get("strong") or {}).get("status"))
        if one is None or other is None:
            unjudged += 1
        elif one == other:
            same += 1
        else:
            differ.append({"at": key, "muter": status, "supercov": row["strong"]["status"], "row": row})
    alone = lambda keys: dict(collections.Counter(key[3] for key in keys))
    return {"muter": len(theirs), "supercov": len(ours), "joined": len(both), "same": same, "no verdict of one": unjudged,
            "only muter": alone(set(theirs) - set(ours)), "only supercov": alone(set(ours) - set(theirs))}, differ


def compare_round(at, report, rows, added, disputes):
    joined, differ = join(report, rows, added)
    if joined["joined"] == joined["no verdict of one"]:
        raise ValueError(f"no shared verdicts in round {at}")
    for change in differ:
        row = change["row"]
        # Apply the change once, even if the tools disagree again or
        # reverse their verdicts in a later round.
        key = (change["at"], row["original"], row["replacement"])
        dispute = disputes.setdefault(key, {"at": change["at"], "row": row, "rounds": []})
        dispute["rounds"].append({"round": at, "muter": change["muter"], "supercov": change["supercov"]})
    return {
        "round": at,
        "supercov verdicts": dict(collections.Counter((row.get("strong") or {}).get("status") for row in rows)),
        "joined": joined,
    }


def test_totals(text):
    """Count each bundle once. XCTest prints the same tests under nested suites too."""
    xctest = re.findall(r"^Test Suite '(?:All|Selected) tests' (?:passed|failed)[^\n]*\n\s*Executed (\d+) tests?, with", text, re.M)
    # During a long mutation check, progress can quote the last test summary.
    output = re.sub(r"^\[supercov\]   .*the command's last line: .*", "", text, flags=re.M)
    testing = re.findall(r"Test run with (\d+) tests?\b", output)
    sizes = [sorted(map(int, counts)) for counts in (xctest, testing)]
    return {"xctest": sum(sizes[0]), "testing": sum(sizes[1]), "bundles": sizes}


def measured_run(text):
    """Bind the timed command to the archive queried after the clock stops."""
    run, = re.findall(r"^Strong mutation for (run_[a-f0-9]+)\b", text, re.M)
    evidence, = re.findall(r"^\[coverage\] evidence: .*?/runs/(run_[a-f0-9]+)/evidence\.raw\.gz$", text, re.M)
    count, = re.findall(r"^\[supercov\] Swift coverage: (\d+) test\(s\)", text, re.M)
    totals = test_totals(text)
    if run != evidence or not int(count) or int(count) != totals["xctest"] + totals["testing"]:
        raise ValueError("Swift mutation run differs from the measured test run")
    return run


def checked_selection(text, rows, files, selected):
    """Compare every selected verdict, including changes Muter did not make."""
    if len({row["id"] for row in rows}) != len(rows):
        raise ValueError("duplicate Swift mutant ID")
    wanted = ({row["id"] for row in rows if row["file"] in files}
              if selected is None else set(selected))
    judged = [row for row in rows if row.get("strong") is not None]
    if not wanted or {row["id"] for row in judged} != wanted:
        raise ValueError("strong verdicts differ from the requested Swift mutations")
    summary = text.rsplit("Strong mutation for ", 1)[-1]
    scope = re.match(r"run_[a-f0-9]+ \((\d+) of its (\d+) mutants", summary)
    if scope and tuple(map(int, scope.groups())) != (len(judged), len(rows)):
        raise ValueError("wrong number of Swift mutations in the export")
    fields = re.findall(r"^  (killed|timeout|survived|no coverage|equivalent|error|unviable) +(\d+)\b", summary, re.M)
    counts = {name.replace(" ", "-"): int(n) for name, n in fields}
    required = {"killed", "timeout", "survived", "no-coverage", "equivalent", "error"}
    if len(fields) != len(counts) or not required <= counts.keys():
        raise ValueError("incomplete or repeated Swift mutation totals")
    if collections.Counter(row["strong"]["status"] for row in judged) != collections.Counter(counts):
        raise ValueError("Swift mutation totals differ from the exported verdicts")
    return judged


OUTSIDE = ".::#<outside every test>"


def verify_record(run, judged, record, tests):
    """A kill can lack an individual witness. A named witness must have passed the baseline."""
    if record["run"] != run or record["mutantSet"] != "muter@17":
        raise ValueError("unexpected Swift mutation record")
    if record["mutants"].keys() != {row["id"] for row in judged}:
        raise ValueError("recorded Swift mutations differ from the export")
    for row in judged:
        strong = row["strong"].copy()
        anchor = strong.pop("anchor", None)
        if strong != record["mutants"][row["id"]] or anchor != record.get("anchors", {}).get(row["id"]):
            raise ValueError(f'wrong Swift verdict for {row["id"]}')
        witness = strong.get("killedBy")
        if witness is not None and (strong["status"] != "killed" or witness == OUTSIDE or tests.get(witness) != "passed"):
            raise ValueError(f'invalid killing test for {row["id"]}')


def test_outcomes(run, page, expected, baseline=None):
    """The CLI can split the test list even with --limit 0."""
    tests = {}
    total = None
    while True:
        reply = page(len(tests))
        data = reply["data"]
        rows = data["tests"]
        if data["run"] != run:
            raise ValueError("wrong Swift test run")
        if data.get("paginationAppliesTo"):
            # A single match pages over observations within that test.
            if tests or expected != 1 or len(rows) != 1:
                raise ValueError("unexpected Swift test detail")
            tests[rows[0]["id"]] = rows[0]["outcome"]
            break
        info = reply["pagination"]
        if info["offset"] != len(tests) or info["returned"] != len(rows):
            raise ValueError("wrong Swift test page")
        if total is None:
            total = info["total"]
        if total < expected or total != info["total"] or not rows:
            raise ValueError("incomplete Swift test list")
        for row in rows:
            if row["id"] in tests:
                raise ValueError("duplicate Swift test ID")
            tests[row["id"]] = row["outcome"]
        if not info["hasMore"]:
            if len(tests) != total:
                raise ValueError("truncated Swift test list")
            break
        if info["nextOffset"] != len(tests) or len(tests) >= total:
            raise ValueError("wrong next Swift test page")
    for name, outcome in tests.items():
        if not isinstance(name, str) or not name.strip() or outcome not in ("passed", "skipped"):
            raise ValueError("invalid Swift baseline test")
    # Swift excludes setup from its count. Keep it until paging is complete.
    tests.pop(OUTSIDE, None)
    if len(tests) != expected:
        raise ValueError("Swift test list differs from the measured count")
    if baseline is not None and tests != baseline:
        raise ValueError("Swift tests or outcomes differ from the warm run")
    return tests


def verify_counts(plain, checked):
    def totals(row):
        return row.get("xctest", 0), row.get("testing", 0), row.get("bundles")

    if not any(totals(plain)[:2]):
        raise ValueError("plain Swift run reported no test totals")
    for row in checked:
        if row["code"] == 0 and totals(row) != totals(plain):
            raise ValueError(f'{row["label"]} reported {totals(row)} tests, expected {totals(plain)}')


def verify_coverage(rows):
    timed = [row for row in rows if re.fullmatch(r"(plain|llvm-cov|supercov)-(first|again|edit)-\d+(-\d+)?", row["label"])]
    plain = next((row for row in timed if row["label"].startswith("plain-") and row["code"] == 0), None)
    if plain is None:
        raise ValueError("no successful plain Swift run")
    for row in timed:
        if row["code"] != 0:
            raise ValueError(f'{row["label"]} failed with {row["code"]}')
    verify_counts(plain, timed)


def verify_tests(rows):
    """The successful Supercov runs must include the same tests as the plain replay."""
    plain, = [row for row in rows if row["label"] == "hand-plain" and row["code"] == 0]
    verify_counts(plain, (row for row in rows if row["label"].startswith("supercov-mutants-")
                          or re.fullmatch(r"hand-[0-9]+-test-[0-9]+", row["label"])))


def snapshot(report, rows, added):
    """Keep the original verdicts, including edits that only one tool made."""
    muter, supercov = {}, {}
    for name, file in report["files"].items():
        for change in file["mutants"]:
            if change["status"] == "Ignored":
                continue
            begin, end = (change["location"][part] for part in ("start", "end"))
            inserted = added.get(name, [])
            span = (original(inserted, begin["line"]), begin["column"], original(inserted, end["line"]), end["column"])
            muter[(name, *span, change["mutatorName"], change["replacement"])] = change["status"]
    for row in rows:
        status = (row.get("strong") or {}).get("status")
        if not status:
            raise ValueError(f'missing Supercov verdict for {row["id"]}')
        supercov[row["id"]] = status
    return {"muter": muter, "supercov": supercov}


def repeated(samples):
    """A median needs the same work in every round. A verdict can still vary."""
    changed = {}
    for tool in ("muter", "supercov"):
        runs = [sample[tool] for sample in samples]
        for at, run in enumerate(runs[1:], 1):
            delta = run.keys() ^ runs[0].keys()
            if delta:
                raise ValueError(f"{tool} edits changed in round {at}: {min(delta)}")
        changes = []
        for key in sorted(runs[0]):
            statuses = [run[key] for run in runs]
            if len(set(statuses)) > 1:
                changes.append({"edit": key, "verdicts": statuses})
        changed[tool] = changes
    return changed
