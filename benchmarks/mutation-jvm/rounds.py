"""Validate the evidence of each timed JVM round before accepting its times."""
import json
import sys
from collections import Counter
from pathlib import Path


def check(directory, project, count, pit):
    times, rounds, answers = [], [], []
    seen = set()
    for number in range(1, count + 1):
        pair = directory / "rounds" / str(number)

        def read(name):
            return json.loads((pair / (name + ".json")).read_text())

        def require(ok, message):
            if not ok:
                raise ValueError(f"{pair}: {message}")

        data = read("summary")["data"]
        run = data["run"]
        tests = data["testOutcomes"]
        require(data["valid"] and data["stale"] is False and data["testExitCode"] == 0
                and data["measurement"]["evidenceCorruptions"] == 0, "invalid measured run")
        require(tests["passed"] > 0 and not any(tests[key] for key in
                ("failed", "flaky", "unknown", "unstarted", "interrupted", "timedOut")), "incomplete tests")
        require(not rounds or tests == rounds[0]["tests"], "test outcomes changed")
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
            row.update(matched=matched, agree=joined["agree"], violations=disputes["total"])
            theirs = read("pit")
            require(theirs["ms"] > 0 and theirs["threads"] == ours["threads"], "invalid PIT time or parallelism")
        for tool in (["pit", "supercov"] if pit else ["supercov"]):
            timing = theirs if tool == "pit" else ours
            require(timing["project"] == project and timing["scenario"] == tool, "wrong timing")
            times.append(dict(timing, round=number))
        rounds.append(row)
    if not answers:
        raise ValueError("no rounds")
    changed = {}
    for key in answers[0]:
        statuses = [answer[key] for answer in answers]
        if len(set(statuses)) > 1:
            changed[key] = statuses
    return {"rounds": rounds, "changed": changed}, times


if __name__ == "__main__":
    folder, name, number, with_pit = sys.argv[1:]
    out = Path(folder)
    report, times = check(out, name, int(number), with_pit == "true")
    (out / "rounds.json").write_text(json.dumps(report, indent=2) + "\n")
    (out / "times.jsonl").write_text("".join(json.dumps(t) + "\n" for t in times))
    print(json.dumps(report))
