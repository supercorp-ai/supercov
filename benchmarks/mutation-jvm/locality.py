"""Balance file groups while keeping nearby mutants on the same worker."""
import collections
import json
from pathlib import Path
import sys

plan_path, history_path, out = map(Path, sys.argv[1:])
plan = json.loads(plan_path.read_text())
history = json.loads(history_path.read_text())["mutants"]
count = plan["shardPlan"]["count"]
by_file = collections.defaultdict(list)
for mutant in plan["mutants"]:
    key = mutant["id"]
    weight = history[key]["durationMs"]
    by_file[mutant["file"]].append((mutant["index"], key, weight))

# Most files stay intact. Split only a file larger than an average shard,
# keeping neighbouring source positions and their overlapping tests together.
total = sum(weight for rows in by_file.values() for _, _, weight in rows)
target = max(1, total // count)
groups = []
for name, rows in sorted(by_file.items()):
    weight = sum(row[2] for row in rows)
    chunks = max(1, (weight + target - 1) // target)
    ceiling = max(1, (weight + chunks - 1) // chunks)
    cost, ids = 0, []
    for _, key, value in sorted(rows):
        if ids and cost + value > ceiling:
            groups.append((cost, ids))
            cost, ids = 0, []
        ids.append(key)
        cost += value
    groups.append((cost, ids))
loads = [0] * count
owners = {}
for cost, ids in sorted(groups, key=lambda group: (-group[0], group[1][0])):
    i = min(range(count), key=lambda shard: (loads[shard], shard))
    for key in ids:
        owners[key] = i + 1
    loads[i] += cost
assert owners.keys() == plan["shardPlan"]["owners"].keys()
plan["shardPlan"]["owners"] = owners
out.write_text(json.dumps(plan))
