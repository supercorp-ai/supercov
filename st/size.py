"""What a release binary is made of: its sections, and its symbols by crate."""
import collections
import gzip
import re
import subprocess
import sys

binary = sys.argv[1]


def out(*command):
    return subprocess.run(command, capture_output=True, text=True, errors="replace").stdout


whole = open(binary, "rb").read()
print(f"== {binary}: {len(whole)} bytes")
stripped = binary + ".stripped"
subprocess.run(["strip", "-o", stripped, binary], check=True)
kept = open(stripped, "rb").read()
print(f"stripped {len(kept)}, gzip -9 {len(gzip.compress(kept, 9))}")
sections = {}
for line in out("readelf", "-SW", stripped).splitlines():
    found = re.match(r"\s*\[\s*\d+\]\s+(\S+)\s+(\S+)\s+([0-9a-f]+)\s+([0-9a-f]+)\s+([0-9a-f]+)", line)
    if found and found[2] != "NOBITS":
        name, at, size = found[1], int(found[4], 16), int(found[5], 16)
        sections[name] = (size, len(gzip.compress(kept[at : at + size], 9)))
for name, (size, packed) in sorted(sections.items(), key=lambda it: -it[1][0])[:14]:
    print(f"  {name:22} {size:>10}  gzip {packed:>10}")

crates = collections.Counter()
data = collections.Counter()
largest = []
for line in out("nm", "--print-size", "--size-sort", "--demangle=rust", binary).splitlines():
    parts = line.split(" ", 3)
    if len(parts) < 4:
        continue
    size, kind, name = int(parts[1], 16), parts[2], parts[3]
    text = re.sub(r"^[<&*(\[ ]*(?:(?:mut|dyn|const|impl|as|fn) )*[<&*(\[ ]*", "", name)
    crate = re.match(r"[A-Za-z_][A-Za-z0-9_]*", text)
    crate = crate[0] if crate else "?"
    if crate in ("core", "alloc", "std"):
        # Whose types the generic code was made for.
        inner = re.search(r"<(?:[&*]|mut |dyn |const )*([a-z_][A-Za-z0-9_]*)::", name)
        for each in re.findall(r"\b([a-z_][a-z0-9_]*)::", name):
            if each not in ("core", "alloc", "std", "hashbrown"):
                crate = f"{each} (std's, for it)"
                break
    if kind in "tTwW":
        crates[crate] += size
    elif kind in "rRdD":
        data[crate] += size
    largest.append((size, kind, name))
print("== code by crate")
for crate, size in crates.most_common(60):
    print(f"  {size:>10}  {crate}")
print(f"  {sum(crates.values()):>10}  in all")
print("== data by name")
for crate, size in data.most_common(40):
    print(f"  {size:>10}  {crate}")
print(f"  {sum(data.values()):>10}  in all")
print("== largest symbols")
for size, kind, name in sorted(largest, reverse=True)[:60]:
    print(f"  {size:>10} {kind} {name[:150]}")
