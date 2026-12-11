"""Generate the three layouts for the pinned KotlinPoet fixture."""
import json
import sys
from pathlib import Path

mode, shard = sys.argv[1], int(sys.argv[2])
files = sorted(p for p in Path("kotlinpoet/src/main").rglob("*") if p.suffix in {".kt", ".java"})
if mode == "native":
    picked = files
else:
    history = json.loads(Path(__file__).with_name("kotlinpoet-file-ms.json").read_text())
    weights = {p: p.stat().st_size if mode == "size" else history.get(str(p), 0) for p in files}
    shares = [[] for _ in range(12)]
    loads = [0] * 12
    for p in sorted(files, key=lambda p: (-weights[p], p)):
        i = min(range(12), key=lambda k: (loads[k], len(shares[k]), k))
        shares[i].append(p)
        loads[i] += weights[p]
    picked = shares[shard - 1]
assert picked
print(*picked, sep="\n")
