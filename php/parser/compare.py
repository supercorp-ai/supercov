"""compare.py <mago's ranges> <php-parser's ranges>: the files where they differ."""
import collections
import sys


def read(path):
    files, current = {}, None
    for line in open(path, encoding="utf-8", errors="surrogateescape"):
        if line.startswith("F "):
            _, errors, name = line.rstrip("\n").split(" ", 2)
            current = files[name] = (int(errors), collections.Counter())
        elif line.strip():
            current[1][line.strip()] += 1
    return files


mago, nikic = read(sys.argv[1]), read(sys.argv[2])
assert mago.keys() == nikic.keys()
states = collections.Counter(("mago " + ("fails" if mago[f][0] else "parses"), "php-parser " + ("fails" if nikic[f][0] else "parses")) for f in mago)
print(len(mago), "files:", dict(states))
both = [f for f in mago if not mago[f][0] and not nikic[f][0]]
print("ranges in files both parse:", sum(sum(mago[f][1].values()) for f in both), "and", sum(sum(nikic[f][1].values()) for f in both))
kinds, shown, apart, line_breaks = collections.Counter(), collections.Counter(), 0, 0
for file in both:
    a, b = mago[file][1] - nikic[file][1], nikic[file][1] - mago[file][1]
    text = open(file, "rb").read() if a or b else b""
    for entry in list(b):
        kind, start, end = entry.split()
        shorter = f"{kind} {start} {int(end) - (2 if text[:int(end)].endswith(b'?>\r\n') else 1)}"
        if text[: int(end)].endswith((b"?>\n", b"?>\r\n")) and a[shorter]:
            same = min(a[shorter], b[entry])
            line_breaks += same
            a[shorter] -= same
            b[entry] -= same
    a, b = +a, +b
    apart += bool(a or b)
    for label, extra in (("only mago", a), ("only php-parser", b)):
        for entry, count in extra.items():
            kind, start, end = entry.split()
            kinds[label, kind] += count
            shown[label, kind] += 1
            if shown[label, kind] <= 4:
                print(f"  {label} {entry} {file}: {text[int(start):int(end)][:110]!r}")
print(line_breaks, "ranges where php-parser takes in the line break after ?> and mago does not")
print(apart, "files with another difference;", dict(kinds))
for file in [f for f in mago if mago[f][0] and not nikic[f][0]][:15]:
    print("  only mago fails:", file)
