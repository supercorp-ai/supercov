"""History backtest of the Lean test runs: supergateway's first-parent commits after the pinned one,
each as a CI run would see it.

For each commit that changes src/: the test files whose Lean run reaches a changed source file
(the modules prepare.py gives the translator) run in Node and in Lean at that commit (TestRuns/run.sh).
Per test, Node's verdict (pass or fail) against Lean's; the covered set is the tests that agreed at
the pinned commit (a test-runs report). Lean's cost is the IR of the changed modules only (the
translator's own time for those modules) plus the Lean runs; Node's is its wall time on the same
files.

Usage (from lean/): backtest.py <supergateway clone, full history> <baseline report.json> <out.jsonl>
                    [--shard i --shards n] [--limit n]
Every shard takes every commit, and of each commit's affected test files those with index i mod n.
One line per commit to out.jsonl.
"""
import argparse, json, os, subprocess, sys, tempfile, time

here = os.path.dirname(os.path.abspath(__file__))
lean_dir = os.path.dirname(here)
PINNED = os.environ.get('SUPERGATEWAY_SHA', '0e25afeeefe4000b2ef99a1b7aa38675464091f4')


def git(repo, *args):
    return subprocess.run(['git', '-C', repo, *args], check=True, capture_output=True, text=True).stdout


def source_commits(repo, head):
    out = []
    for c in git(repo, 'rev-list', '--first-parent', '--reverse', f'{PINNED}..{head}').split():
        parent = git(repo, 'rev-parse', f'{c}^1').strip()
        changed = [f for f in git(repo, 'diff', '--name-only', parent, c, '--', 'src').split() if f.endswith('.ts')]
        if changed:
            out.append((c, parent, changed))
    return out


def lines(path):
    try:
        return [json.loads(l) for l in open(path) if l.startswith('{')]
    except FileNotFoundError:
        return []


def verdicts(path):
    """Top-level test outcomes of a reporter log: name -> True (pass) / False (fail)."""
    v = {}
    for r in lines(path):
        if 'name' in r and r.get('nesting', 0) == 0 and not r.get('skip') and not r.get('todo'):
            v[r['name']] = bool(r.get('ok'))
    return v


def run(cmd, **kw):
    t = time.time()
    p = subprocess.run(cmd, capture_output=True, text=True, **kw)
    return p, time.time() - t


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('repo')
    ap.add_argument('baseline')
    ap.add_argument('out')
    ap.add_argument('--shard', type=int, default=0)
    ap.add_argument('--shards', type=int, default=1)
    ap.add_argument('--limit', type=int, default=0)
    ap.add_argument('--head', default='origin/main')
    a = ap.parse_args()
    repo = os.path.abspath(a.repo)

    base = json.load(open(a.baseline))
    agreeing = {}
    for f in base['files']:
        agreeing[f['file']] = {t[0] for t in f['tests'] if t[2] == 'agree'}

    mine = source_commits(repo, a.head)
    if a.limit:
        mine = mine[:a.limit]
    lock = None
    out = open(a.out, 'a')
    for c, parent, changed in mine:
        rec = {'commit': c, 'parent': parent, 'changed': changed}
        try:
            git(repo, 'checkout', '--quiet', '--force', c)
            git(repo, 'clean', '-fdq', '-e', 'node_modules')
            h = git(repo, 'rev-parse', f'{c}:package-lock.json').strip()
            if h != lock:
                p, _ = run(['npm', 'ci', '--no-audit', '--no-fund'], cwd=repo)
                if p.returncode != 0:
                    raise RuntimeError('npm ci failed: ' + p.stderr[-300:])
                lock = h
            p, build_s = run(['npm', 'run', 'build'], cwd=repo)
            if p.returncode != 0:
                raise RuntimeError('build failed: ' + p.stderr[-300:])
            rec['node_build_s'] = round(build_s, 1)
            # affected test files: their Lean run translates a changed source file
            tests = sorted(f'tests/{n}' for n in os.listdir(os.path.join(repo, 'tests')) if n.endswith('.test.ts'))
            affected = []
            t0 = time.time()
            for t in tests:
                with tempfile.TemporaryDirectory() as d:
                    p = subprocess.run([sys.executable, os.path.join(here, 'prepare.py'), repo, t, d, os.path.join(lean_dir, 'shims')],
                                       capture_output=True, text=True)
                    files = set()
                    for l in p.stdout.split('\n'):
                        l = l.strip()
                        if l:
                            files.add(os.path.relpath(l, d) if os.path.isabs(l) else l)
                if any(ch in files for ch in changed):
                    affected.append(t)
            rec['select_s'] = round(time.time() - t0, 1)
            rec['affected_files'] = affected
            rec['shard'] = [a.shard, a.shards]
            per = []
            for t in [f for i, f in enumerate(affected) if i % a.shards == a.shard]:
                env = dict(os.environ, KEEP='1')
                p, wall = run(['bash', os.path.join(here, 'run.sh'), repo, t], cwd=lean_dir, env=env)
                summary = next((json.loads(l) for l in p.stdout.split('\n') if l.startswith('{')), {})
                work = next((l.split()[-1] for l in p.stdout.split('\n') if l.startswith('work:')), None)
                node_v = verdicts(os.path.join(work, 'node.jsonl')) if work else {}
                lean_v = verdicts(os.path.join(work, 'lean.jsonl')) if work else {}
                ir_us = 0
                full_ir_us = 0
                for r in lines(os.path.join(work, 'translate.jsonl')) if work else []:
                    if 'init' in r and 'micros' in r:
                        full_ir_us += r['micros']
                        if r.get('file') in changed:
                            ir_us += r['micros']
                covered = agreeing.get(t, set())
                tests_out = []
                for name, nok in node_v.items():
                    lok = lean_v.get(name)
                    tests_out.append({'test': name, 'node': nok, 'lean': lok, 'covered': name in covered})
                per.append({
                    'file': t,
                    'node_ms': summary.get('node_ms'), 'lean_ms': summary.get('lean_ms'),
                    'translate_ms': summary.get('compile_ms'),
                    'ir_changed_ms': round(ir_us / 1000, 1), 'ir_all_ms': round(full_ir_us / 1000, 1),
                    'lean_output': summary.get('lean_output', [])[:3],
                    'tests': tests_out,
                })
                if work:
                    subprocess.run(['rm', '-r', work])
            rec['files'] = per
        except Exception as e:  # one commit's failure is reported, the rest go on
            rec['error'] = str(e)[:500]
        out.write(json.dumps(rec) + '\n')
        out.flush()
        cov = [x for f in rec.get('files', []) for x in f['tests'] if x['covered']]
        print(c[:7], 'files', len(rec.get('affected_files', [])), 'covered', len(cov),
              'differ', sum(1 for x in cov if x['lean'] != x['node']), rec.get('error', ''), flush=True)


if __name__ == '__main__':
    main()
