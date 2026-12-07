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


def pct(a, b):
    return f"{100 * a / b:.1f}%" if b else '—'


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
    msgs = [m for m in r.get('lean_output', []) if m.startswith(('OUTSIDE', 'FUEL', 'LEAN THREW', 'CRASHED', 'STALLED'))]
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
# Test-seconds: each test weighed by its Node time from lean-proofs' classification run at the
# same commit (data/tests-0e25afe.jsonl: file, test, ms, impure, pure).
TIMES = os.path.join(os.path.dirname(os.path.abspath(__file__)), 'data', 'tests-0e25afe.jsonl')
timed = [json.loads(l) for l in open(TIMES)] if os.path.isfile(TIMES) else []
outcome = {}
for r in done:
    for name, _nesting, o in r.get('tests', []):
        outcome[(r['file'], name)] = o
# Tests whose subject is the real operating system: a model checks them only against its own
# model of the OS (process groups, reaping, signals, real buffers and pipes).
REAL_OS = re.compile(r'process.group|reap|zombie|orphan|signal|SIG[A-Z]+|detached|backpressure|EPIPE|'
                     r'high.?water|kill|pid\b|grandchild|exit code|ownedProcess|childReaping', re.I)


def real_os(t):
    return bool(REAL_OS.search(t['test']) or REAL_OS.search(t['file']))


impure_t = [t for t in timed if not t['pure']]
total_s = sum(t['ms'] for t in impure_t) / 1000
ran_s = sum(t['ms'] for t in impure_t if outcome.get((t['file'], t['test'])) in ('agree', 'differ')) / 1000
agree_s = sum(t['ms'] for t in impure_t if outcome.get((t['file'], t['test'])) == 'agree') / 1000
os_t = [t for t in impure_t if real_os(t)]
summary.update({'impure_test_seconds': round(total_s, 1), 'impure_seconds_ran_in_lean': round(ran_s, 1),
                'impure_seconds_agree': round(agree_s, 1), 'real_os_seconds': round(sum(t['ms'] for t in os_t) / 1000, 1)})
json.dump({'summary': summary, 'files': rows,
           'blockers': [{'reason': k, 'tests': n, 'files': blocker_files[k]} for k, n in blockers.most_common()]},
          open(out, 'w'), indent=1)

s = summary
print('### Node event-loop model: supergateway test files in Lean\n')
if timed:
    print(f"- **impure test-seconds expressible (ran in Lean): {ran_s:.1f} s of {total_s:.1f} s ({pct(ran_s, total_s)})**")
    print(f"- **impure test-seconds agreeing with Node: {agree_s:.1f} s of {total_s:.1f} s ({pct(agree_s, total_s)})**")
    print(f"- impure tests whose subject is the real OS: {len(os_t)} tests, {s['real_os_seconds']} s (listed below)")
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

if timed:
    secs = collections.defaultdict(float)
    for t in impure_t:
        secs[t['file']] += t['ms'] / 1000
    byfile = {r['file']: r for r in rows}
    print('\n#### Most expensive impure files: Node vs Lean, and what stops them\n')
    print('Node s: the tests\' own time in the classification run; Node wall ms / Lean ms: this run (Lean: the')
    print('linking program elaborated and run, on the virtual clock).\n')
    print('| file | Node s | tests ran/agree | Node wall ms | Lean ms | blocker |')
    print('|---|---|---|---|---|---|')
    for f, sec in sorted(secs.items(), key=lambda x: -x[1])[:30]:
        r = byfile.get(f, {})
        msgs = [m for m in r.get('lean_output', []) if m.startswith(('OUTSIDE', 'FUEL', 'LEAN THREW', 'CRASHED', 'STALLED'))]
        print(f"| {f} | {sec:.1f} | {ran(r)}/{r.get('agree')} of {r.get('node_tests')} | {r.get('node_ms')} | {r.get('lean_ms')} | {(msgs[0] if msgs else '').replace('|', '/')[:110]} |")
    print('\n#### Tests whose subject is the real OS (checkable only against a model of the OS)\n')
    by = collections.defaultdict(list)
    for t in os_t:
        by[t['file']].append(t)
    for f, ts in sorted(by.items(), key=lambda x: -sum(t['ms'] for t in x[1])):
        print(f"- {f}: {len(ts)} tests, {sum(t['ms'] for t in ts) / 1000:.1f} s")
