"""Read the completed run after timing it, including every saved test."""
import json
from pathlib import Path
import subprocess
import sys


def require(condition, message):
    if not condition:
        raise ValueError(message)


def capture(exe, output, index):
    def query(run, *args):
        return json.loads(subprocess.check_output([exe, "runs", run, *args, "--json"]))

    summary = query("latest", "summary")["data"]
    run = summary["run"]
    require(summary["valid"] and not summary["stale"] and summary["testExitCode"] == 0, "invalid baseline")
    tests = {}
    while True:
        page = query(run, "test", "", "--limit", "0", "--offset", str(len(tests)))
        require(page["data"]["run"] == run, "test page of another run")
        for test in page["data"]["tests"]:
            require(test["id"] not in tests, "duplicate test")
            tests[test["id"]] = test
        if not page.get("pagination", {}).get("hasMore"):
            break
        require(page["data"]["tests"] and page["pagination"]["nextOffset"] == len(tests), "missing test page")
    require(len(tests) == summary["tests"] + summary["setups"] and summary["tests"] > 0, "wrong test count")
    path = Path(".supercov/runs") / run / "strong-mutation.json"
    record = json.loads(path.read_text())
    require(record["run"] == run and record["mutantSet"] == "infection@0.35.16", "wrong mutation run")
    checked = dict(tests=tests, record=record, summary=summary)
    (output / f"checked-{index}.json").write_text(json.dumps(checked, sort_keys=True) + "\n")


if __name__ == "__main__":
    capture(sys.argv[1], Path(sys.argv[2]), int(sys.argv[3]))
