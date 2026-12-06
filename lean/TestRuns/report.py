"""Join TestRuns results for a project's test files: which tests are impure, which ran in Lean,
which agree with Node, what stopped the rest (ranked), and Lean vs Node time per file.

Usage: report.py <project root> <results dir> <out.json>  (markdown on stdout)
Each `<results dir>/*.out` is run.sh's output for one file; a file with no JSON line timed out."""
import json, os, re, sys, collections

root, results, out = sys.argv[1:4]

# A test file is impure when it reaches servers, sockets, timers or child processes, directly or
# through the project's test helpers.
IMPURE = {
    'process': r"helpers/gateway-process|helpers/process-tree|helpers/lifecycle-control",
    'observed': r"helpers/observed-gateway",
    'module mocks': r"mock\.module\(",
    'child process': r"child_process|\bspawn\(",
    'http/net': r"node:http\b|node:net\b|createServer\(|\bfetch\(|WebSocket|node:https\b",
    'timers': r"setTimeout|setInterval|setImmediate|mock\.timers|timers/promises|enableFakeTimers",
}


def family(src):
    for name, pat in IMPURE.items():
        if re.search(pat, src):
            return name
    return 'pure'


rows = []
for name in sorted(os.listdir(results)):
    if not name.endswith('.out'):
        continue
    text = open(os.path.join(results, name)).read()
    test = name[:-4].replace('__', '/')
    src = open(os.path.join(root, test)).read() if os.path.isfile(os.path.join(root, test)) else ''
    line = next((l for l in text.splitlines() if l.startswith('{')), None)
    row = json.loads(line) if line else {'file': test, 'node_tests': None, 'timeout': True}
    row['file'] = test
    row['family'] = family(src)
    row['sites'] = len(re.findall(r"\b(?:test|it)\s*\(", src))
    rows.append(row)

impure = [r for r in rows if r['family'] != 'pure']
done = [r for r in rows if not r.get('timeout') and r.get('node_tests') is not None]


def total(rs, k):
    return sum(r.get(k) or 0 for r in rs)


def ran(r):
    return (r.get('agree') or 0) + (r.get('differ') or 0)


blockers = collections.Counter()
blocker_files = collections.defaultdict(list)
for r in done:
    stopped = r.get('not_run_in_lean') or 0
    if not stopped:
        continue
    msgs = [m for m in r.get('lean_output', []) if m.startswith(('OUTSIDE', 'FUEL', 'LEAN THREW'))]
    reason = re.sub(r' AT .*$', '', msgs[0]) if msgs else 'tests did not run in Lean (no message)'
    blockers[reason] += stopped
    blocker_files[reason].append(r['file'])
for r in rows:
    if r.get('timeout'):
        blockers['run timed out'] += r['sites']
        blocker_files['run timed out'].append(r['file'])

summary = {
    'files': len(rows),
    'impure_files': len(impure),
    'node_tests': total(done, 'node_tests'),
    'impure_node_tests': total([r for r in impure if r in done], 'node_tests'),
    'impure_ran_in_lean': sum(ran(r) for r in impure if r in done),
    'impure_agree': total([r for r in impure if r in done], 'agree'),
    'all_ran_in_lean': sum(ran(r) for r in done),
    'all_agree': total(done, 'agree'),
    'timeouts': sum(1 for r in rows if r.get('timeout')),
}
json.dump({'summary': summary, 'files': rows,
           'blockers': [{'reason': k, 'tests': n, 'files': blocker_files[k]} for k, n in blockers.most_common()]},
          open(out, 'w'), indent=1)


def pct(a, b):
    return f"{100 * a / b:.1f}%" if b else '—'


s = summary
print('### Node event-loop model: supergateway test files in Lean\n')
print(f"- test files: {s['files']} ({s['impure_files']} impure), Node tests: {s['node_tests']}")
print(f"- impure tests expressible (ran in Lean): {s['impure_ran_in_lean']}/{s['impure_node_tests']} ({pct(s['impure_ran_in_lean'], s['impure_node_tests'])})")
print(f"- impure tests agreeing with Node: {s['impure_agree']}/{s['impure_node_tests']} ({pct(s['impure_agree'], s['impure_node_tests'])})")
print(f"- all tests agreeing with Node: {s['all_agree']}/{s['node_tests']} ({pct(s['all_agree'], s['node_tests'])}); timed-out files: {s['timeouts']}\n")
print('| family | files | Node tests | ran in Lean | agree |')
print('|---|---|---|---|---|')
for fam in list(IMPURE) + ['pure']:
    rs = [r for r in done if r['family'] == fam]
    print(f"| {fam} | {sum(1 for r in rows if r['family'] == fam)} | {total(rs, 'node_tests')} | {sum(ran(r) for r in rs)} | {total(rs, 'agree')} |")
print('\n#### Blockers, by tests they stop\n')
for k, n in blockers.most_common(25):
    print(f"- {n} tests, {len(blocker_files[k])} files: `{k[:160]}`")
print('\n#### Files with tests running in Lean (Lean vs Node time)\n')
print('Lean ms: elaborating the program that links the modules, and running it. Compile ms:')
print('translating, and compiling the modules this shard had not compiled yet (each module once).\n')
print('| file | family | agree/Node tests | differ | Node ms | Lean ms | compile ms |')
print('|---|---|---|---|---|---|---|')
for r in sorted(done, key=lambda r: -ran(r)):
    if ran(r):
        print(f"| {r['file']} | {r['family']} | {r['agree']}/{r['node_tests']} | {r['differ']} | {r['node_ms']} | {r['lean_ms']} | {r.get('compile_ms')} |")
