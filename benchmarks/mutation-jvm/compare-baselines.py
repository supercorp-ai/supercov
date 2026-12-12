"""Compare the shard artifacts downloaded from the two KotlinPoet benchmark runs."""

import argparse
import json
from collections import Counter
from pathlib import Path


def read(directory, filename):
    return json.loads((directory / filename).read_text())


def load_shards(directory):
    records = {}
    for shard in range(1, 13):
        path = directory / f"shard-{shard}"
        plan = read(path, "plan.json")
        verdicts = read(path, "verdicts.json")["mutants"]
        planned = {m["id"] for m in plan["mutants"]}
        if len(planned) != len(plan["mutants"]) or planned != verdicts.keys():
            raise ValueError(f"{path}: planned and saved mutant IDs differ")
        for mutant in plan["mutants"]:
            identity = mutant["id"]
            if identity in records:
                raise ValueError(f"{path}: duplicate mutant {identity}")
            status = verdicts[identity]["status"]
            if status == "error":
                raise ValueError(f"{path}: mutant {identity} has an error verdict")
            candidates = sorted(
                (plan["tests"][c["test"]]["id"], c["reason"])
                for c in mutant["candidates"]
            )
            records[identity] = (shard, candidates, status)
    return records


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("independent", type=Path)
    parser.add_argument("shared", type=Path)
    args = parser.parse_args()
    independent = load_shards(args.independent)
    shared = load_shards(args.shared)
    differences = [
        identity for identity in sorted(independent.keys() | shared.keys())
        if independent.get(identity) != shared.get(identity)
    ]
    if differences:
        raise SystemExit("Different plans or verdicts for:\n" + "\n".join(differences))
    if not independent:
        raise SystemExit("The benchmark planned no mutants")
    print(f"{len(independent)} unique mutants with matching shards, candidates and verdicts")
    for status, count in sorted(Counter(v[2] for v in independent.values()).items()):
        print(f"{status}: {count}")


if __name__ == "__main__":
    main()
