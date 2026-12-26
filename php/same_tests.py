"""same_tests.py <manifest.json> <evidence> <evidence>: whether two runs of a
suite credit each test with the same points, matching the tests by name."""
import collections
import glob
import json
import pathlib
import struct
import sys

manifest = json.load(open(sys.argv[1]))
where = {}
for file, found in manifest.items():
    for statement in found["statements"]:
        for key in statement["keys"]:
            where.setdefault(key, f"{file}:{statement['line']}")


def read(directory):
    tables = {}
    for path in glob.glob(f"{directory}/tests*.json"):
        name = pathlib.Path(path).stem
        tables[name.removeprefix("tests-") if "-" in name else ""] = json.load(open(path))["tests"]
    tests = collections.defaultdict(set)
    for path in glob.glob(f"{directory}/*.bin"):
        table = tables.get(pathlib.Path(path).name.split("-")[0], tables.get("", {}))
        data, at = open(path, "rb").read(), 0
        while at < len(data):
            test, count = struct.unpack_from("<II", data, at)
            tests[table.get(str(test), "(no test)")].update(struct.unpack_from(f"<{count}I", data, at + 8))
            at += 8 + 4 * count
    return tests, len(tables)


(a, one), (b, other) = read(sys.argv[2]), read(sys.argv[3])
outside = a.pop("(no test)", set()), b.pop("(no test)", set())
same = [name for name in a if a[name] == b.get(name)]
print(f"{len(a)} tests with hits in {one} process(es), {len(b)} in {other}; the same points in {len(same)}; "
      f"whole run {len(set().union(*a.values(), outside[0]))} and {len(set().union(*b.values(), outside[1]))} points, "
      f"{len(set().union(*a.values(), outside[0]) ^ set().union(*b.values(), outside[1]))} in one only")
apart = [name for name in set(a) | set(b) if a.get(name) != b.get(name)]
points = collections.Counter(where.get(key, key) for name in apart for key in a.get(name, set()) ^ b.get(name, set()))
print(len(apart), "tests differ, at", points.most_common(12))
