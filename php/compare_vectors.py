"""Each test's condition vectors, by the prototype and by the slow way.

    compare_vectors.py <manifest.json> <ours> <table.json> <slow>
"""

import collections
import glob
import json
import struct
import sys


def records(where):
    tests = collections.defaultdict(set)
    for path in glob.glob(f"{where}/*.bin"):
        data = open(path, "rb").read()
        at = 0
        while at < len(data):
            test, count = struct.unpack_from("<II", data, at)
            tests[test].update(struct.unpack_from(f"<{count}I", data, at + 8))
            at += 8 + 4 * count
    return tests


manifest = json.load(open(sys.argv[1]))
known = {}  # number -> (file, offset, vector, outcome)
decisions = set()
wide = collections.Counter()
for name, found in manifest.items():
    for decision in found["decisions"]:
        if len(decision["conditions"]) > 1:
            decisions.add((name, decision["offset"]))
            wide[len(decision["conditions"])] += 1
            for vector, result, key in decision["vectors"]:
                known[key] = (name, decision["offset"], vector, bool(result))
table = json.load(open(sys.argv[3]))
slow_decisions = {(name, offset) for name, offset, _, _ in table}
print(len(decisions), "compound decisions in ours,", len(slow_decisions), "in the slow one, in both", len(decisions & slow_decisions),
      "; by conditions", dict(sorted(wide.items())))
for extra in sorted(decisions ^ slow_decisions)[:10]:
    print("  only", "ours" if extra in decisions else "slow", extra)
starts = sorted((first, name, offset, count) for name, offset, first, count in table)
decoded = {}


def decode(key):
    if key not in decoded:
        low, high = 0, len(starts)
        while high - low > 1:
            middle = (low + high) // 2
            low, high = (middle, high) if starts[middle][0] <= key else (low, middle)
        first, name, offset, count = starts[low]
        code, outcome = divmod(key - first, 2)
        vector = ""
        for _ in range(count):
            code, digit = divmod(code, 3)
            vector += "-TF"[digit]
        decoded[key] = (name, offset, vector, bool(outcome))
    return decoded[key]


a = {test: {known[k] for k in keys if k in known} for test, keys in records(sys.argv[2]).items()}
b = {test: {decode(k) for k in keys} for test, keys in records(sys.argv[4]).items()}
same = only_a = only_b = 0
odd = collections.Counter()
for test in set(a) | set(b):
    x, y = a.get(test, set()), b.get(test, set())
    same += len(x & y)
    only_a += len(x - y)
    only_b += len(y - x)
    for item in x - y:
        odd[("ours", item)] += 1
    for item in y - x:
        odd[("slow", item)] += 1
print(f"vectors per test: {same} the same, {only_a} only ours, {only_b} only the slow one; distinct {len(set().union(*a.values()))} and {len(set().union(*b.values()))}")
for item, count in odd.most_common(10):
    print("  ", count, item)
