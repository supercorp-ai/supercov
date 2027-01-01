"""Validate the evidence of each timed JVM round before accepting its times."""
import json
import re
import sys
import xml.etree.ElementTree as ET
from collections import Counter
from pathlib import Path


# A timeout or exhausted heap counts as detected in PIT's statistics.
# Keep the actual outcomes separate. A runner error or invalid bytecode
# gives us no usable test result for a benchmark comparison.
PIT_DETECTED = {"KILLED", "TIMED_OUT", "MEMORY_ERROR"}


def unique_fields(pairs):
    # A repeated mutation ID would silently replace the first verdict.
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON key {key}")
        result[key] = value
    return result


def pit_verdicts(path):
    # A bytecode offset is local to a method and its overload. Different
    # mutators can change the same instruction. Ignore XML report order.
    verdicts = {}
    for item in ET.parse(path).getroot().findall("mutation"):
        method = [item.findtext(key) for key in
                  ("mutatedClass", "mutatedMethod", "methodDescription", "mutator")]
        indexes = sorted(int(node.text) for node in item.findall("indexes/index"))
        status = item.get("status")
        if not (all(method) and indexes and status):
            raise ValueError(f"{path}: missing PIT identity or status")
        if status not in PIT_DETECTED and status not in {"SURVIVED", "NO_COVERAGE"}:
            raise ValueError(f"{path}: unsupported PIT status {status}")
        if item.get("detected") != ("true" if status in PIT_DETECTED else "false"):
            raise ValueError(f"{path}: inconsistent PIT detection for {status}")
        # A JUnit parameter provider can fail before the first case runs.
        # PIT then names the test template but reports zero tests run.
        killer = (item.findtext("killingTest") or "").strip()
        if bool(killer) != (status == "KILLED"):
            raise ValueError(f"{path}: inconsistent PIT killing test for {status}")
        key = " ".join(method + [",".join(map(str, indexes))])
        if key in verdicts:
            raise ValueError(f"{path}: duplicate PIT mutant {key}")
        verdicts[key] = status
    return verdicts


def check_pit_totals(path, counts):
    # The source join can omit synthetic methods, so even a truncated XML
    # report can cover the entire join. PIT prints one summary per module.
    log = path.read_text(errors="replace")
    totals = re.findall(r">> Generated (\d+) mutations Killed (\d+)\b", log)
    uncovered = re.findall(r">> Mutations with no coverage (\d+)\b", log)
    if not totals or len(totals) != len(uncovered):
        raise ValueError(f"{path}: missing PIT statistics")
    logged = (sum(int(n) for n, _ in totals), sum(int(k) for _, k in totals), sum(map(int, uncovered)))
    reported = (sum(counts.values()), sum(counts[s] for s in PIT_DETECTED), counts["NO_COVERAGE"])
    if logged != reported:
        raise ValueError(f"{path}: PIT statistics {logged} disagree with XML {reported}")


def changes(answers):
    changed = {}
    if answers:
        for key in answers[0]:
            statuses = [answer[key] for answer in answers]
            if len(set(statuses)) > 1:
                changed[key] = statuses
    return changed


def check(directory, project, count, pit):
    times, rounds, answers = [], [], []
    pit_answers = []
    seen = set()
    for number in range(1, count + 1):
        pair = directory / "rounds" / str(number)

        def read(name):
            return json.loads((pair / (name + ".json")).read_text(), object_pairs_hook=unique_fields)

        def require(ok, message):
            if not ok:
                raise ValueError(f"{pair}: {message}")

        report = read("summary")
        require(report["ok"] is True and report["command"] == "coverage.summary", "wrong coverage summary")
        data = report["data"]
        run = data["run"]
        tests = data["testOutcomes"]
        require(data["valid"] and data["stale"] is False and data["testExitCode"] == 0
                and data["measurement"]["evidenceCorruptions"] == 0, "invalid measured run")
        require(tests["passed"] > 0 and not any(tests[key] for key in
                ("failed", "flaky", "unknown", "unstarted", "interrupted", "timedOut")), "incomplete tests")
        require(not rounds or tests == rounds[0]["tests"], "test outcomes changed")
        require(all(type(n) is int and n >= 0 for n in tests.values())
                and data["tests"] == tests["passed"] + tests["skipped"] + tests["todo"],
                "inconsistent test totals")
        strong, result = read("strong-mutation"), read("supercov-strong")
        require(run and run not in seen and strong["run"] == result["run"] == run, "wrong or reused run")
        seen.add(run)
        summary = result["summary"]
        statuses = {key: value["status"] for key, value in strong["mutants"].items()}
        counts = Counter(statuses.values())
        require(summary["commandExitCode"] == 0 and not summary["notRun"] and not summary["error"]
                and len(statuses) == summary["mutants"] > 0, "incomplete mutation pass")
        for status in ("killed", "survived", "timeout", "no-coverage", "equivalent", "unviable", "unplaceable"):
            require(counts.pop(status, 0) == summary["noCoverage" if status == "no-coverage" else status],
                    f"wrong count for {status}")
        require(not counts, "unknown verdict")
        require(strong["mutantSet"] == result["mutantSet"] == "pitest@1.17.1", "wrong JVM mutant set")
        # The CLI can show only a subset. Its total and every displayed ID
        # must still agree with the full verdict file for this run.
        survivors = result["survivors"]
        shown = [entry["id"] for entry in survivors["shown"]]
        require(survivors["total"] == summary["survived"] and len(shown) == len(set(shown))
                and all(statuses.get(key) == "survived" for key in shown), "inconsistent survivor list")
        require(not answers or statuses.keys() == answers[0].keys(), "mutation set changed")
        answers.append(statuses)
        row = {"round": number, "run": run, "tests": tests, "mutants": len(statuses)}
        ours = read("supercov")
        require(ours["measureMs"] > 0 and ours["strongMs"] > 0, "missing Supercov time")
        if pit:
            joined = read("supercov-pit")
            matched, disputes = joined["matched"], joined["soundnessViolations"]
            require(joined["run"] == run and joined["supercov"] == len(statuses)
                    and matched > 0 and matched + joined["onlyPit"]["total"] == joined["pit"]
                    and matched + joined["onlySupercov"]["total"] == len(statuses)
                    and joined["agree"] + disputes["total"] + sum(joined["notCompared"].values()) == matched,
                    "inconsistent PIT comparison")
            # The full report includes synthetic code that may have no
            # source location to compare. Count its verdicts as well.
            verdicts = pit_verdicts(pair / "pit.xml")
            require(len(verdicts) >= joined["pit"], "incomplete PIT report")
            pit_counts = Counter(verdicts.values())
            check_pit_totals(pair / "pit.log", pit_counts)
            require(not pit_answers or verdicts.keys() == pit_answers[0].keys(), "PIT mutation set changed")
            pit_answers.append(verdicts)
            row.update(pitReported=len(verdicts), pitStatuses=dict(sorted(pit_counts.items())),
                       matched=matched, agree=joined["agree"], violations=disputes["total"])
            theirs = read("pit")
            require(theirs["ms"] > 0 and theirs["threads"] == ours["threads"], "invalid PIT time or parallelism")
        for tool in (["pit", "supercov"] if pit else ["supercov"]):
            timing = theirs if tool == "pit" else ours
            require(timing["project"] == project and timing["scenario"] == tool, "wrong timing")
            times.append(dict(timing, round=number))
        rounds.append(row)
    if not answers:
        raise ValueError("no rounds")
    return {"rounds": rounds, "changed": changes(answers), "pitChanged": changes(pit_answers)}, times


if __name__ == "__main__":
    folder, name, number, with_pit = sys.argv[1:]
    out = Path(folder)
    report, times = check(out, name, int(number), with_pit == "true")
    (out / "rounds.json").write_text(json.dumps(report, indent=2) + "\n")
    (out / "times.jsonl").write_text("".join(json.dumps(t) + "\n" for t in times))
    print(json.dumps(report))
