"""Compare Swift mutations from the same timed round, at original source positions."""
import collections


def original(added, line):
    """A line of the commented file as a line of the package's."""
    for before, number in enumerate(added):
        if number + before >= line:
            return line - before
    return line - len(added)


THEIRS = {"Killed": "killed", "Survived": "survived", "Timeout": "killed", "RuntimeError": "killed", "NoCoverage": "survived"}
OURS = {"killed": "killed", "survived": "survived", "timeout": "killed", "no-coverage": "survived"}


def join(report, rows, added):
    theirs, ours = {}, {}
    for name, file in report["files"].items():
        for one in file["mutants"]:
            if one["status"] != "Ignored":
                # Muter's range of a ternary begins where the whole expression does.
                place = one["location"]["end" if one["mutatorName"] == "SwapTernary" else "start"]
                key = (name, original(added.get(name, []), place["line"]), place["column"], one["mutatorName"])
                if key in theirs:
                    raise ValueError(f"duplicate Muter change at {key}")
                theirs[key] = one["status"]
    for row in rows:
        place = row["span"]["end" if row["mutator"] == "SwapTernary" else "start"]
        key = (row["file"], *place, row["mutator"])
        if key in ours:
            raise ValueError(f"duplicate Supercov change at {key}")
        ours[key] = row
    both = sorted(set(theirs) & set(ours))
    differ, same, unjudged = [], 0, 0
    for key in both:
        one, other = THEIRS.get(theirs[key]), OURS.get((ours[key].get("strong") or {}).get("status"))
        if one is None or other is None:
            unjudged += 1
        elif one == other:
            same += 1
        else:
            differ.append({"at": key, "muter": theirs[key], "supercov": ours[key]["strong"]["status"], "row": ours[key]})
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
