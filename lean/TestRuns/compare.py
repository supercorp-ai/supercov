import json, sys
# lean_ms: elaborating the linking program and running it; compile_ms: translating and compiling
# the modules not compiled before (cached by content, so mostly a first run's cost).
node_f, lean_f, refused_f, node_ms, lean_ms, test = sys.argv[1:7]
compile_ms = int(sys.argv[7]) if len(sys.argv) > 7 else None
# The run's own report on stderr: `lean ms` (running, after loading), `deep load ms` (reading IR).
run_ms = load_ms = None
if len(sys.argv) > 8:
    try:
        for line in open(sys.argv[8]):
            if line.startswith('lean ms '):
                run_ms = int(line.split()[2])
            elif line.startswith('deep load ms '):
                load_ms = int(line.split()[3])
    except (OSError, ValueError):
        pass
def load(f):
    out = []
    for line in open(f):
        line = line.strip()
        if line.startswith('{'):
            out.append(json.loads(line))
        elif line:
            out.append({'raw': line})
    return out
node, lean = load(node_f), load(lean_f)
key = lambda r: (r.get('name'), r.get('nesting'))
nodes = {key(r): r for r in node if 'name' in r}
leans = {key(r): r for r in lean if 'name' in r}
agree = [k for k in nodes if k in leans and nodes[k]['ok'] == leans[k]['ok']]
differ = [k for k in nodes if k in leans and nodes[k]['ok'] != leans[k]['ok']]
missing = [k for k in nodes if k not in leans]
refused = sum(1 for _ in open(refused_f))
raw = [r['raw'] for r in lean if 'raw' in r and 'warning:' not in r['raw'] and not r['raw'].startswith(('Consider','Note','Hint','  ','[apply]','This'))]
print(json.dumps({'file': test, 'node_tests': len(nodes), 'agree': len(agree), 'differ': len(differ),
                  'not_run_in_lean': len(missing), 'node_passed': sum(1 for r in nodes.values() if r['ok']),
                  'refused_functions': refused, 'node_ms': int(node_ms), 'lean_ms': int(lean_ms), 'compile_ms': compile_ms,
                  'run_ms': run_ms, 'load_ms': load_ms,
                  'lean_output': raw[:3],
                  # per test: (name, nesting, outcome) — agree, differ, or not run in Lean
                  'tests': [[k[0], k[1], 'agree' if k in agree else 'differ' if k in differ else 'missing']
                            for k in nodes]}))
for k in differ:
    print('  differ', k, 'node', nodes[k].get('error'), '| lean', leans[k].get('error'))
for k in missing[:5]:
    print('  missing', k)
